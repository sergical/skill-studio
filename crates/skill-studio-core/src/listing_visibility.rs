//! Per-skill listing state: which skills a harness shows the model with a
//! description, with a name only, or not at all. Claude Code and Codex
//! follow the algorithms in docs/agent-skill-conventions.md "Model listing
//! budgets". Discovery rows summarize the metadata found on disk.
mod pi_listing;

use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};
use std::sync::Arc;

use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

use crate::error::{CoreError, ErrorCode};
use crate::identity::{AgentId, ProjectRef, RootScope};
use crate::listing_cost::{
    claude_budget, claude_settings, codex_budget, codex_listing_settings, listed_skills,
    listed_skills_reusing, ClaudeBudget, ClaudeListingSettings, CodexLimit, DeploymentReads,
    ListedSkill,
};
use crate::ops::Operation;
use crate::ports::{OpContext, Runtime};
use crate::timing::{op_timing, step, steps_inside};

/// What one harness shows the model for one skill.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum ListingState {
    /// Name and full description.
    Described,
    /// Name and a shortened description.
    Truncated,
    /// Name only.
    NameOnly,
    /// Not listed: the budget ran out.
    Omitted,
    /// Not listed: manual-only, off, parked, or rejected.
    Hidden,
}

/// Wording from the local skill after the harness applies its listing limits.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct ListingDescription {
    /// The description in the estimated listing.
    #[schemars(extend("x-untrusted" = true))]
    pub shown: String,
    /// Original text beyond the cutoff.
    #[schemars(extend("x-untrusted" = true))]
    pub remainder: String,
}

/// One skill in one harness listing.
#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
pub struct ListingEntry {
    /// Name as the harness lists it. Claude Code prefixes plugin skills.
    #[schemars(extend("x-untrusted" = true))]
    pub name: String,
    /// Deployment folder. Null for entries known only from a session.
    #[schemars(extend("x-untrusted" = true))]
    pub path: Option<PathBuf>,
    /// Plugin identified by the scanner. Other entries come from a skill folder or session.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[schemars(extend("x-untrusted" = true))]
    pub plugin: Option<String>,
    /// Model listing state for a preview. For discovery, describes the scanned entry only.
    pub state: ListingState,
    /// Why a hidden skill is hidden.
    pub hidden_reason: Option<String>,
    /// Exact text for scanned Claude Code and Codex skills with a description.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub description_preview: Option<ListingDescription>,
    /// Description characters in the preview, or in the discovered metadata for discovery rows.
    pub shown_description_chars: u64,
    /// Description characters before any cut.
    pub full_description_chars: u64,
    /// Claude Code's usage score: uses times a 7-day half-life decay, at least 10%.
    pub usage_score: Option<f64>,
    /// State in the last recorded session, when one was found.
    pub observed: Option<ListingState>,
    /// False for entries Skill Studio does not scan, such as bundled skills.
    pub scanned: bool,
    /// Description characters in the last recorded session, when one was
    /// found and the harness records them (Codex).
    pub observed_description_chars: Option<u64>,
    /// Set when another agent's invocation setting disagrees with this one,
    /// such as a skill Claude Code keeps manual-only that Codex still lists.
    /// Holds the skill name.
    #[schemars(extend("x-untrusted" = true))]
    pub invocation_mismatch: Option<String>,
}

/// The setting that controls the budget, and how to change it.
#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
pub struct ListingSetting {
    /// Setting key.
    pub key: String,
    /// Current value, when set.
    #[schemars(extend("x-untrusted" = true))]
    pub current: Option<String>,
    /// File to edit.
    #[schemars(extend("x-untrusted" = true))]
    pub file: PathBuf,
    /// chezmoi source file when chezmoi manages `file`: edit this one, or
    /// chezmoi reverts the change.
    #[schemars(extend("x-untrusted" = true))]
    pub chezmoi_source: Option<PathBuf>,
    /// The text to put in `file` for the requested budget.
    #[schemars(extend("x-untrusted" = true))]
    pub snippet: String,
    /// Revision needed for an in-app edit. Absent for managed, linked and read-only settings.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub edit_revision: Option<String>,
}

/// The session the observed states come from.
#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
pub struct ObservedSession {
    /// Transcript file.
    #[schemars(extend("x-untrusted" = true))]
    pub transcript: PathBuf,
    /// Time of the listing, as recorded.
    #[schemars(extend("x-untrusted" = true))]
    pub at: Option<String>,
    /// Model id that answered in that session.
    #[schemars(extend("x-untrusted" = true))]
    pub model: Option<String>,
    /// Entries in that listing.
    pub listed: usize,
    /// Entries with a description.
    pub described: usize,
}

/// Model selection from the winning config layer.
#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
pub struct ConfiguredListingModel {
    /// Model id or alias, as written.
    #[schemars(extend("x-untrusted" = true))]
    pub name: String,
    /// Settings layer that supplied the value.
    #[schemars(extend("x-untrusted" = true))]
    pub file: PathBuf,
}

/// Evidence behind the current listing row. Session captures are reported independently.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum ListingEvidence {
    /// Discovered deployments and their descriptions.
    #[default]
    Discovery,
    /// A prediction produced by a supported client renderer.
    Preview,
}

/// One harness listing in one scope.
#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
pub struct HarnessListing {
    /// How this listing was produced.
    #[serde(default)]
    pub evidence: ListingEvidence,
    /// Rendered base prompt skills section, including markup and file locations.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[schemars(extend("x-untrusted" = true))]
    pub base_prompt_skills: Option<String>,
    /// Harness id.
    pub harness: AgentId,
    /// Project sessions include global skills.
    pub scope: RootScope,
    /// Budget when this report computed one for the client.
    pub budget: Option<u64>,
    /// `characters` or `tokens` (UTF-8 bytes divided by four).
    pub budget_unit: String,
    /// Full preview size in `budget_unit`, or an estimate from discovered metadata for discovery rows.
    pub full_size: u64,
    /// How the budget was resolved.
    #[schemars(extend("x-untrusted" = true))]
    pub budget_source: String,
    /// Context window in tokens, when known.
    pub context_window_tokens: Option<u64>,
    /// The most characters of one description the agent lists: Claude Code's
    /// skillListingMaxDescChars in this scope, or Codex's fixed cap.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub description_char_limit: Option<usize>,
    /// The layer controlling the Claude Code per-skill cap, independent of its total budget.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub description_limit_setting: Option<ListingSetting>,
    /// Configured model, independent of the model in the last recorded session.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub configured_model: Option<ConfiguredListingModel>,
    /// Where the context window came from.
    #[schemars(extend("x-untrusted" = true))]
    pub context_source: String,
    /// True when no model or context size was found.
    pub uses_default_context_window: bool,
    /// What Skill Studio infers instead of reading.
    pub notes: Vec<String>,
    /// The setting that controls the budget.
    pub setting: Option<ListingSetting>,
    /// The session that supplied `observed` states.
    pub observed_session: Option<ObservedSession>,
    /// The costs that decide which tier the listing is in, when the
    /// harness has tiers (Codex).
    pub thresholds: Option<ListingThresholds>,
    /// Entries in listing order; hidden entries last.
    pub entries: Vec<ListingEntry>,
}

/// Which of Codex's three listing forms applies.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum ListingTier {
    /// Every description is whole.
    AllDescribed,
    /// Every skill is listed; descriptions are cut to about the same length.
    DescriptionsShortened,
    /// No descriptions; skills past the budget are left out.
    NamesOnly,
}

/// The listing costs, in the listing's `budget_unit`.
#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
pub struct ListingThresholds {
    /// The tier the budget puts the listing in.
    pub tier: ListingTier,
    /// Cost with every description whole.
    pub full_cost: u64,
    /// Cost with names and paths only.
    pub names_only_cost: u64,
    /// Cost of the skill roots table that short paths need; included in
    /// both costs above.
    pub roots_table_cost: u64,
    /// Average cost of one more name-and-path line.
    pub average_line_cost: u64,
    /// Average description characters each listed skill keeps.
    pub average_description_chars: u64,
    /// The highest budget the setting accepts.
    pub cap: Option<u64>,
    /// The tier and the distance to the next one, in plain words.
    pub summary: String,
}

/// The tier and how far the budget is from the next tier, in plain words.
/// `16602` as `16,602`.
fn grouped(n: u64) -> String {
    let digits = n.to_string();
    let mut out = String::new();
    for (i, c) in digits.chars().enumerate() {
        if i > 0 && (digits.len() - i).is_multiple_of(3) {
            out.push(',');
        }
        out.push(c);
    }
    out
}

fn thresholds_summary(t: &ListingThresholds, budget: u64, unit: &str, omitted: usize) -> String {
    let cap = t
        .cap
        .map(|c| format!(" The setting is capped at {} {unit}.", grouped(c)))
        .unwrap_or_default();
    match t.tier {
        ListingTier::AllDescribed => format!(
            "Every description is whole. {} {unit} are left before Codex starts to shorten descriptions.{cap}",
            grouped(budget - t.full_cost)
        ),
        ListingTier::DescriptionsShortened => {
            let left = budget - t.names_only_cost;
            let left_text = grouped(left);
            format!(
                "Every skill is listed, and descriptions are cut to about {} characters. {} more {unit} would keep every description whole. {left_text} {unit} are left before Codex drops all descriptions, about {} more skills.{cap}",
                t.average_description_chars,
                grouped(t.full_cost - budget),
                grouped(left / t.average_line_cost.max(1))
            )
        }
        ListingTier::NamesOnly => format!(
            "No descriptions, and {omitted} skills are left out. {} more {unit} would list every skill with a shortened description.{cap}",
            grouped(t.names_only_cost - budget)
        ),
    }
}

/// Input for `listing`.
#[derive(Debug, Default, Clone, Serialize, Deserialize, JsonSchema)]
pub struct ListingRequest {
    /// Also report this project. It must be in the runtime scope.
    #[schemars(extend("x-untrusted" = true))]
    pub project_path: Option<PathBuf>,
    /// Predict Claude Code at this `skillListingBudgetFraction` (0 to 1).
    pub claude_budget_fraction: Option<f64>,
    /// Predict Claude Code with this context window in tokens.
    pub claude_context_window_tokens: Option<u64>,
    /// Predict Codex at this `skills.max_context_tokens` (capped at 10000).
    pub codex_max_context_tokens: Option<u64>,
    /// Compare Claude Code with this session transcript instead of the newest one.
    #[schemars(extend("x-untrusted" = true))]
    pub claude_transcript: Option<PathBuf>,
    /// Compare Codex with this session rollout (`.codex/sessions/**/rollout-*.jsonl`)
    /// instead of the newest one. Its listing also decides which plugins
    /// Codex loaded and the alias order.
    #[serde(default)]
    #[schemars(extend("x-untrusted" = true))]
    pub codex_transcript: Option<PathBuf>,
}

/// One scan shared by the listing estimates and the session report.
pub(crate) struct ListingInputs {
    pub(crate) inventory: crate::dto::Inventory,
    claude_history: BTreeMap<RootScope, Vec<Arc<RecordedListing>>>,
}

impl ListingInputs {
    pub(crate) fn read(
        rt: &Runtime,
        ctx: &OpContext,
        scopes: &[RootScope],
        req: &ListingRequest,
    ) -> Result<Self, CoreError> {
        let clock = rt.ports.clock.as_ref();
        let started = clock.monotonic();
        let mut scan_scopes = scopes.to_vec();
        let mut claude_history = BTreeMap::new();
        if rt
            .ports
            .catalog
            .facts
            .iter()
            .any(|facts| facts.id.as_str() == AgentId::CLAUDE_CODE)
        {
            let mut recordings = ClaudeRecordings::default();
            for scope in scopes {
                let history = read_claude_history(rt, scope, req, &mut recordings)?;
                // A global estimate borrows bundled entries from a saved session.
                // Scan its known project too so local skills in that record can be excluded.
                if let Some(project) = history.first().and_then(|r| r.project_scope(rt)) {
                    if !scan_scopes.contains(&project) {
                        scan_scopes.push(project);
                    }
                }
                claude_history.insert(scope.clone(), history);
            }
        }
        let mut steps = vec![step(clock, "claude_listing_history", started)];
        let scan_started = clock.monotonic();
        let inventory = crate::ops::scan_for_listing(rt, ctx, &scan_scopes);
        steps.push(step(clock, "listing_scan", scan_started));
        steps.extend(steps_inside("listing_scan", ctx.take_steps()));
        ctx.record_timing(op_timing(clock, "listing_inputs", started, steps));
        Ok(Self {
            inventory: inventory?,
            claude_history,
        })
    }
}

/// Every harness listing for the global scope and the requested project.
#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
pub struct ListingReport {
    /// Rows in scope, then harness, order.
    pub listings: Vec<HarnessListing>,
    /// Whether the scan behind the rows read every skill folder. Not part
    /// of the schema 1 wire shape; the schema 2 `skill_lists` answer says
    /// `partial` from it.
    #[serde(skip)]
    #[schemars(skip)]
    pub completeness: crate::dto::Completeness,
}

/// Predicts each harness listing and reads the last recorded Claude Code
/// listing for comparison. Reads only; it never writes agent settings.
pub fn listing(
    rt: &Runtime,
    ctx: &OpContext,
    req: &ListingRequest,
) -> Result<ListingReport, CoreError> {
    rt.run(Operation::Listing, ctx, || {
        let clock = rt.ports.clock.as_ref();
        let started = clock.monotonic();
        let scopes = listing_scopes(rt, req)?;
        let _folder_guard = rt.ports.history.guard_read_data_folder()?;
        let mut steps = vec![step(clock, "listing_data_folder_wait", started)];
        let inputs = ListingInputs::read(rt, ctx, &scopes, req);
        steps.extend(ctx.take_steps());
        let inputs = inputs.inspect_err(|_| {
            ctx.record_timing(op_timing(clock, "listing", started, steps.clone()));
        })?;
        let rows_started = clock.monotonic();
        let report = listing_rows(rt, ctx, &inputs, &scopes, req)?;
        steps.push(step(clock, "listing_prediction", rows_started));
        ctx.record_timing(op_timing(clock, "listing", started, steps));
        Ok(report)
    })
}

/// The global scope, plus the requested project when it is in the runtime
/// scope.
pub(crate) fn listing_scopes(
    rt: &Runtime,
    req: &ListingRequest,
) -> Result<Vec<RootScope>, CoreError> {
    if req
        .claude_budget_fraction
        .is_some_and(|f| !(f > 0.0 && f <= 1.0))
    {
        return Err(CoreError::new(
            ErrorCode::InvalidRequest,
            "claude_budget_fraction must be above 0 and at most 1",
        ));
    }
    let mut scopes = vec![RootScope::Global];
    if let Some(path) = &req.project_path {
        let project = rt
            .scope
            .projects
            .iter()
            .find(|p| p.lexical == *path || p.canonical == *path)
            .ok_or_else(|| {
                CoreError::new(ErrorCode::InvalidRequest, "Project is not in the scope").at(path)
            })?;
        scopes.push(RootScope::Project(ProjectRef(project.lexical.clone())));
    }
    Ok(scopes)
}

/// Every harness listing for `scopes`, from an inventory the caller already
/// scanned under the shared lease.
pub(crate) fn listing_rows(
    rt: &Runtime,
    ctx: &OpContext,
    inputs: &ListingInputs,
    scopes: &[RootScope],
    req: &ListingRequest,
) -> Result<ListingReport, CoreError> {
    let inventory = &inputs.inventory;
    let mut listings = Vec::new();
    for scope in scopes {
        for facts in &rt.ports.catalog.facts {
            ctx.checkpoint()?;
            use crate::harness::{registered_harness, ListingRenderer};
            listings.push(
                match registered_harness(facts.id.as_str()).map(|row| row.renderer) {
                    Some(ListingRenderer::Claude) => claude_listing(
                        rt,
                        inventory,
                        facts,
                        scope,
                        req,
                        inputs.claude_history.get(scope).map_or(&[], Vec::as_slice),
                    )?,
                    Some(ListingRenderer::Codex) => {
                        codex_listing(rt, inventory, facts, scope, req)?
                    }
                    Some(ListingRenderer::Pi) => {
                        pi_listing::pi_base_prompt(rt, inventory, facts, scope)
                    }
                    Some(ListingRenderer::Discovery) | None => {
                        discovery_listing(rt, inventory, facts, scope)?
                    }
                },
            );
        }
    }
    Ok(ListingReport {
        listings,
        completeness: inventory.completeness,
    })
}

fn hidden_entry(skill: &ListedSkill, name: String) -> ListingEntry {
    ListingEntry {
        name,
        path: Some(skill.path.clone()),
        state: ListingState::Hidden,
        hidden_reason: skill.hidden.map(str::to_string),
        description_preview: None,
        shown_description_chars: 0,
        full_description_chars: skill.description.chars().count() as u64,
        usage_score: None,
        observed: None,
        plugin: skill.plugin.clone(),
        scanned: true,
        observed_description_chars: None,
        invocation_mismatch: None,
    }
}

fn discovery_listing(
    rt: &Runtime,
    inventory: &crate::dto::Inventory,
    facts: &crate::harness::HarnessFacts,
    scope: &RootScope,
) -> Result<HarnessListing, CoreError> {
    let mut entries: Vec<ListingEntry> = listed_skills(rt, inventory, facts, scope, None)?
        .into_values()
        .map(|skill| {
            if skill.hidden.is_some() {
                return hidden_entry(&skill, skill.name.clone());
            }
            let chars = skill.description.chars().count() as u64;
            ListingEntry {
                name: skill.name,
                path: Some(skill.path),
                state: ListingState::Described,
                hidden_reason: None,
                description_preview: None,
                shown_description_chars: chars,
                full_description_chars: chars,
                usage_score: None,
                observed: None,
                plugin: skill.plugin.clone(),
                scanned: true,
                observed_description_chars: None,
                invocation_mismatch: None,
            }
        })
        .collect();
    entries.sort_by_key(|e| e.state == ListingState::Hidden);
    let full_size = entries
        .iter()
        .filter(|e| e.state != ListingState::Hidden)
        .map(|e| e.name.chars().count() as u64 + e.full_description_chars + 5)
        .sum();
    Ok(folder_listing(facts, scope, entries, full_size))
}

fn folder_listing(
    facts: &crate::harness::HarnessFacts,
    scope: &RootScope,
    entries: Vec<ListingEntry>,
    full_size: u64,
) -> HarnessListing {
    HarnessListing {
        base_prompt_skills: None,
        evidence: ListingEvidence::Discovery,
        harness: facts.id.clone(),
        scope: scope.clone(),
        budget: None,
        budget_unit: "characters".into(),
        full_size,
        budget_source: "discovery only".into(),
        context_window_tokens: None,
        description_char_limit: None,
        description_limit_setting: None,
        configured_model: None,
        context_source: "not used".into(),
        uses_default_context_window: false,
        notes: Vec::new(),
        setting: None,
        observed_session: None,
        thresholds: None,
        entries,
    }
}

// ---------------------------------------------------------------------------
// Claude Code
// ---------------------------------------------------------------------------

/// One line of Claude Code's listing, as `oVn` in 2.1.327 measures it.
#[derive(Debug, Clone)]
pub(crate) struct ClaudeLine {
    /// Width of `- name`.
    pub name_width: u64,
    /// Width of `- name: description`.
    pub full_width: u64,
    /// Bundled and `name-only` entries keep their form and are never cut.
    pub fixed: bool,
    /// Usage score; higher keeps its description first.
    pub score: f64,
}

/// Which lines keep their description. Mirrors Claude Code 2.1.327 `oVn`:
/// when the full listing fits, every line keeps it. Otherwise fixed lines
/// stay as they are, every other line starts as a name, and descriptions
/// come back in score order (stable, so ties keep listing order) while
/// each one still fits in what is left.
pub(crate) fn claude_allocate(lines: &[ClaudeLine], budget: u64) -> Vec<bool> {
    let joins = lines.len().saturating_sub(1) as u64;
    let total: u64 = lines.iter().map(|l| l.full_width).sum::<u64>() + joins;
    if total <= budget {
        return vec![true; lines.len()];
    }
    let base: u64 = lines
        .iter()
        .map(|l| if l.fixed { l.full_width } else { l.name_width })
        .sum::<u64>()
        + joins;
    let mut left = budget.cast_signed() - base.cast_signed();
    let mut order: Vec<usize> = (0..lines.len()).filter(|i| !lines[*i].fixed).collect();
    order.sort_by(|a, b| {
        lines[*b]
            .score
            .partial_cmp(&lines[*a].score)
            .unwrap_or(std::cmp::Ordering::Equal)
    });
    let mut kept: Vec<bool> = lines.iter().map(|l| l.fixed).collect();
    for i in order {
        let gain = (lines[i].full_width - lines[i].name_width).cast_signed();
        if gain <= left {
            kept[i] = true;
            left -= gain;
        }
    }
    kept
}

/// Display width the way Claude Code counts it for ASCII text: UTF-16
/// units, without newlines. Wide and combining characters can differ.
pub(crate) fn claude_width(text: &str) -> u64 {
    text.encode_utf16()
        .filter(|u| *u != u16::from(b'\n'))
        .count() as u64
}

/// `ibt`: the description plus `when_to_use`, cut to `cap` with an ellipsis.
fn claude_description(skill: &ListedSkill, cap: usize) -> ListingDescription {
    let text = match &skill.when_to_use {
        Some(when) => format!("{} - {when}", skill.description),
        None => skill.description.clone(),
    };
    let units: Vec<u16> = text.encode_utf16().collect();
    if units.len() > cap {
        let (shown, rest) = units.split_at(cap.saturating_sub(1));
        ListingDescription {
            shown: format!("{}…", String::from_utf16_lossy(shown)),
            remainder: String::from_utf16_lossy(rest),
        }
    } else {
        ListingDescription {
            shown: text,
            remainder: String::new(),
        }
    }
}

/// `jBr`: uses times `max(0.5^(days/7), 0.1)`, from `skillUsage` in
/// `~/.claude.json`.
fn claude_scores(rt: &Runtime) -> BTreeMap<String, f64> {
    let path = rt.scope.global_root_path(Path::new(".claude.json"));
    let Ok(bytes) = rt.ports.fs.read_capped(&path, 32 * 1024 * 1024) else {
        return BTreeMap::new();
    };
    let Ok(config) = serde_json::from_slice::<serde_json::Value>(&bytes) else {
        return BTreeMap::new();
    };
    let now = rt.ports.clock.now().timestamp_millis() as f64;
    config
        .get("skillUsage")
        .and_then(serde_json::Value::as_object)
        .map(|usage| {
            usage
                .iter()
                .filter_map(|(name, row)| {
                    let count = row.get("usageCount")?.as_f64()?;
                    let last = row.get("lastUsedAt")?.as_f64()?;
                    let days = (now - last) / 86_400_000.0;
                    let score = count * 0.5_f64.powf(days / 7.0).max(0.1);
                    // Three decimals: enough to order skills, stable across calls.
                    Some((name.clone(), (score * 1000.0).round() / 1000.0))
                })
                .collect()
        })
        .unwrap_or_default()
}

/// The first full skill listing recorded in a Claude Code transcript.
struct RecordedListing {
    cwd: Option<PathBuf>,
    session: ObservedSession,
    /// Names in listing order, with whether each kept a description and its
    /// line width.
    lines: Vec<(String, bool, u64)>,
}

impl RecordedListing {
    fn was_recorded_at_home(&self, rt: &Runtime) -> bool {
        let home = &rt.scope.home;
        if let Some(cwd) = &self.cwd {
            return cwd == &home.lexical || cwd == &home.canonical;
        }
        let folder = self
            .session
            .transcript
            .parent()
            .and_then(Path::file_name)
            .and_then(|f| f.to_str());
        folder.is_some_and(|folder| {
            folder == claude_project_slug(&home.lexical)
                || folder == claude_project_slug(&home.canonical)
        })
    }

    fn project_scope(&self, rt: &Runtime) -> Option<RootScope> {
        let folder = self.session.transcript.parent()?.file_name()?.to_str()?;
        rt.scope
            .projects
            .iter()
            .filter(|p| match &self.cwd {
                Some(cwd) => cwd.starts_with(&p.lexical) || cwd.starts_with(&p.canonical),
                None => {
                    claude_project_slug(&p.lexical) == folder
                        || claude_project_slug(&p.canonical) == folder
                }
            })
            .max_by_key(|p| p.lexical.components().count())
            .map(|p| RootScope::Project(ProjectRef(p.lexical.clone())))
    }
}

/// What recorded sessions show about one entry Skill Studio does not scan.
#[derive(Debug, Clone, Default)]
struct Unscanned {
    /// Width of the line with its description, when one was seen.
    full_width: Option<u64>,
    /// True when a session listed it without a description.
    seen_name_only: bool,
}

/// Claude Code's project folder name: every character that is not ASCII
/// alphanumeric becomes `-`.
pub(crate) fn claude_project_slug(path: &Path) -> String {
    path.to_string_lossy()
        .chars()
        .map(|c| if c.is_ascii_alphanumeric() { c } else { '-' })
        .collect()
}

fn newest_transcripts(rt: &Runtime, scope: &RootScope) -> Vec<PathBuf> {
    let projects = rt.scope.global_root_path(Path::new(".claude/projects"));
    let dirs: Vec<PathBuf> = match scope {
        RootScope::Project(project) => vec![projects.join(claude_project_slug(&project.0))],
        RootScope::Global => rt
            .ports
            .fs
            .read_dir(&projects)
            .unwrap_or_default()
            .into_iter()
            .filter(|e| !crate::skill_sessions::temporary_claude_project(rt, &e.name))
            .map(|e| projects.join(e.name))
            .collect(),
    };
    let mut files = Vec::new();
    for dir in dirs {
        for entry in rt.ports.fs.read_dir(&dir).unwrap_or_default() {
            if !Path::new(&entry.name)
                .extension()
                .is_some_and(|e| e.eq_ignore_ascii_case("jsonl"))
            {
                continue;
            }
            let path = dir.join(&entry.name);
            if let Some(modified) = rt
                .ports
                .fs
                .symlink_metadata(&path)
                .ok()
                .and_then(|f| f.modified)
            {
                files.push((modified, path));
            }
        }
    }
    files.sort_by_key(|f| std::cmp::Reverse(f.0));
    files.into_iter().take(20).map(|(_, p)| p).collect()
}

/// A Doctor or Listing call can use the same recording for global and project rows.
#[derive(Default)]
pub(crate) struct ClaudeRecordings(BTreeMap<PathBuf, Option<Arc<RecordedListing>>>);

impl ClaudeRecordings {
    fn newest(&mut self, rt: &Runtime, scope: &RootScope) -> Vec<Arc<RecordedListing>> {
        newest_transcripts(rt, scope)
            .into_iter()
            .filter_map(|path| {
                self.0
                    .entry(path)
                    .or_insert_with_key(|path| read_recorded_listing(rt, path).map(Arc::new))
                    .clone()
            })
            .collect()
    }
}

fn read_recorded_listing(rt: &Runtime, path: &Path) -> Option<RecordedListing> {
    let (header, truncated) = rt.ports.fs.read_prefix(path, 64 * 1024).ok()?;
    let recording = parse_recorded_listing(path, &header);
    if !truncated
        || recording
            .as_ref()
            .is_some_and(|r| r.session.model.is_some())
    {
        return recording;
    }
    let (bytes, _) = rt.ports.fs.read_prefix(path, 2 * 1024 * 1024).ok()?;
    parse_recorded_listing(path, &bytes)
}

fn parse_recorded_listing(path: &Path, bytes: &[u8]) -> Option<RecordedListing> {
    let text = String::from_utf8_lossy(bytes);
    let mut listing = None;
    let mut model = None;
    for line in text.lines() {
        if listing.is_none() && line.contains("\"skill_listing\"") {
            let Ok(row) = serde_json::from_str::<serde_json::Value>(line) else {
                continue;
            };
            let Some(attachment) = row.get("attachment") else {
                continue;
            };
            if attachment.get("type").and_then(serde_json::Value::as_str) != Some("skill_listing")
                || attachment
                    .get("isInitial")
                    .and_then(serde_json::Value::as_bool)
                    != Some(true)
            {
                continue;
            }
            listing = Some((
                attachment.clone(),
                row.get("cwd")
                    .and_then(serde_json::Value::as_str)
                    .map(PathBuf::from),
                row.get("timestamp")
                    .and_then(serde_json::Value::as_str)
                    .map(str::to_string),
            ));
        }
        if model.is_none() && line.contains("\"assistant\"") && line.contains("\"model\"") {
            if let Ok(row) = serde_json::from_str::<serde_json::Value>(line) {
                model = row
                    .get("message")
                    .and_then(|m| m.get("model"))
                    .and_then(serde_json::Value::as_str)
                    .filter(|m| m.starts_with("claude-"))
                    .map(str::to_string);
            }
        }
        if listing.is_some() && model.is_some() {
            break;
        }
    }
    let (attachment, cwd, at) = listing?;
    let content = attachment.get("content")?.as_str()?;
    let names: Vec<String> = attachment
        .get("names")?
        .as_array()?
        .iter()
        .filter_map(|n| n.as_str().map(str::to_string))
        .collect();
    let lines: Vec<_> = parse_listing(content, &names)
        .into_iter()
        .map(|(name, description, width)| (name, description.is_some(), width))
        .collect();
    Some(RecordedListing {
        cwd,
        session: ObservedSession {
            transcript: path.to_path_buf(),
            at,
            model,
            listed: lines.len(),
            described: lines.iter().filter(|(_, described, _)| *described).count(),
        },
        lines,
    })
}

/// The name and description flag of a line that starts a listing entry:
/// `- name`, `- name: description`, or `- name (alias): description`.
fn entry_head<'a>(line: &'a str, known: &BTreeSet<&str>) -> Option<(&'a str, bool)> {
    let rest = line.strip_prefix("- ")?;
    let (head, described) = match rest.split_once(": ") {
        Some((head, _)) => (head, true),
        None => (rest, false),
    };
    let name = head.split(" (").next().unwrap_or(head);
    known.contains(name).then_some((name, described))
}

/// Splits a listing into entries. Each entry starts with `- <name>` at the
/// start of a line; descriptions can span lines.
pub(crate) fn parse_listing(content: &str, names: &[String]) -> Vec<(String, Option<String>, u64)> {
    let known: BTreeSet<&str> = names.iter().map(String::as_str).collect();
    let mut out = Vec::new();
    let mut text_lines = content.split('\n').peekable();
    while let Some(line) = text_lines.next() {
        let Some((name, described)) = entry_head(line, &known) else {
            continue;
        };
        let mut description = described.then(|| {
            line.split_once(": ")
                .map_or("", |(_, text)| text)
                .to_owned()
        });
        let mut width = claude_width(line);
        while let Some(next) = text_lines.peek() {
            if entry_head(next, &known).is_some() {
                break;
            }
            if let Some(text) = &mut description {
                text.push('\n');
                text.push_str(next);
            }
            width += claude_width(next);
            text_lines.next();
        }
        out.push((name.to_string(), description, width));
    }
    out
}

fn read_claude_history(
    rt: &Runtime,
    scope: &RootScope,
    req: &ListingRequest,
    recordings: &mut ClaudeRecordings,
) -> Result<Vec<Arc<RecordedListing>>, CoreError> {
    let mut history = recordings.newest(rt, scope);
    if let Some(path) = &req.claude_transcript {
        let projects = rt.scope.global_root_path(Path::new(".claude/projects"));
        let inside = match (
            rt.ports.fs.canonicalize(path),
            rt.ports.fs.canonicalize(&projects),
        ) {
            (Ok(file), Ok(root)) => file.starts_with(&root),
            _ => false,
        };
        if !inside {
            return Err(CoreError::new(
                ErrorCode::InvalidRequest,
                "The transcript must be a Claude Code session file in this home",
            )
            .at(path));
        }
        let chosen = read_recorded_listing(rt, path).ok_or_else(|| {
            CoreError::new(
                ErrorCode::InvalidRequest,
                "No skill listing in this transcript",
            )
            .at(path)
        })?;
        history.insert(0, Arc::new(chosen));
    }
    Ok(history)
}

struct ClaudeEntries {
    lines: Vec<ClaudeLine>,
    listed: Vec<ListingEntry>,
    hidden: Vec<ListingEntry>,
    unscanned_count: usize,
    unclassified_count: usize,
}

fn unclassified_note(count: usize) -> String {
    format!("Skipped {count} recorded entries from an unconfigured project whose names could be local to that project. Add the project to distinguish its skills from bundled entries.")
}

fn claude_entries(
    rt: &Runtime,
    inventory: &crate::dto::Inventory,
    skills: BTreeMap<String, ListedSkill>,
    scope: &RootScope,
    settings: &ClaudeListingSettings,
    history: &[Arc<RecordedListing>],
    scores: &BTreeMap<String, f64>,
) -> ClaudeEntries {
    let recorded = history.first();
    let mut hidden = Vec::new();
    // Claude Code lists one entry per name (`fi(..., "name")`): the first wins.
    let mut by_name: BTreeMap<String, ListedSkill> = BTreeMap::new();
    for skill in skills.into_values() {
        let name = match &skill.plugin {
            Some(plugin) => format!("{plugin}:{}", skill.name),
            None => skill.name.clone(),
        };
        let override_value = settings.overrides.get(&name).map(String::as_str);
        if skill.hidden.is_some() || matches!(override_value, Some("off" | "user-invocable-only")) {
            let mut entry = hidden_entry(&skill, name);
            if entry.hidden_reason.is_none() {
                entry.hidden_reason = Some("off in agent settings".into());
            }
            hidden.push(entry);
            continue;
        }
        by_name.entry(name).or_insert(skill);
    }
    // Entries Skill Studio does not scan (bundled skills, plugin commands,
    // MCP prompts) come from recorded sessions. One seen both with and
    // without a description is not bundled, so it competes for the budget.
    // A session recorded in another project lists that project's skills;
    // they are not this scope's entries. Names that only match a skill in
    // some other project (a built-in command, say) stay.
    let recording_scope = recorded.and_then(|r| r.project_scope(rt));
    let unknown_project = matches!(scope, RootScope::Global)
        && recording_scope.is_none()
        && recorded.is_some_and(|r| !r.was_recorded_at_home(rt));
    let home_names: BTreeSet<&str> = history
        .iter()
        .filter(|r| unknown_project && r.was_recorded_at_home(rt))
        .flat_map(|r| r.lines.iter().map(|(name, _, _)| name.as_str()))
        .collect();
    let mut unclassified_count = 0;
    let other_project_names: BTreeSet<String> = inventory
        .skills
        .iter()
        .flat_map(|skill| skill.deployments.iter().map(move |d| (skill, d)))
        .filter(|(_, d)| {
            d.harness
                .as_ref()
                .is_some_and(|h| h.as_str() == AgentId::CLAUDE_CODE)
                && &d.root.scope != scope
                && Some(&d.root.scope) == recording_scope.as_ref()
        })
        .map(|(skill, d)| {
            d.frontmatter
                .as_ref()
                .and_then(|f| f.name.clone())
                .unwrap_or_else(|| skill.name.0.clone())
        })
        .collect();
    let mut seen: BTreeMap<String, Unscanned> = BTreeMap::new();
    for listing in history {
        for (name, described, width) in &listing.lines {
            let facts = seen.entry(name.clone()).or_default();
            if *described {
                facts.full_width = Some(*width);
            } else {
                facts.seen_name_only = true;
            }
        }
    }
    // Listing order: the recorded session's order, then scanned names it
    // did not have, plain skills before plugin skills, by name.
    let mut order: Vec<String> = Vec::new();
    let mut unscanned: BTreeMap<String, Unscanned> = BTreeMap::new();
    if let Some(recorded) = recorded {
        for (name, _, _) in &recorded.lines {
            if by_name.contains_key(name) {
                order.push(name.clone());
            } else if !other_project_names.contains(name) && hidden.iter().all(|h| &h.name != name)
            {
                // Current settings can turn off an entry the session listed.
                if matches!(
                    settings.overrides.get(name).map(String::as_str),
                    Some("off" | "user-invocable-only")
                ) {
                    hidden.push(ListingEntry {
                        name: name.clone(),
                        path: None,
                        state: ListingState::Hidden,
                        hidden_reason: Some("off in agent settings".into()),
                        description_preview: None,
                        shown_description_chars: 0,
                        full_description_chars: 0,
                        usage_score: None,
                        observed: None,
                        plugin: None,
                        scanned: false,
                        observed_description_chars: None,
                        invocation_mismatch: None,
                    });
                    continue;
                }
                // A transcript contains names, not source paths. The synced
                // namespace and names observed at home can be attributed globally
                // without scanning a project outside the user's selected scope.
                if unknown_project
                    && !name.starts_with("anthropic-skills:")
                    && !home_names.contains(name.as_str())
                {
                    unclassified_count += 1;
                    continue;
                }
                unscanned.insert(name.clone(), seen.get(name).cloned().unwrap_or_default());
                order.push(name.clone());
            }
        }
    }
    let mut rest: Vec<&String> = by_name.keys().filter(|n| !order.contains(n)).collect();
    rest.sort_by_key(|n| (n.contains(':'), (*n).clone()));
    order.extend(rest.into_iter().cloned());

    let mut lines = Vec::new();
    let mut entries = Vec::new();
    for name in &order {
        let score = scores.get(name).copied().unwrap_or(0.0);
        if let Some(skill) = by_name.get(name) {
            let preview = claude_description(skill, settings.max_desc_chars);
            let description = &preview.shown;
            // An empty description is listed as a name. Claude Code may
            // fill it from the body, which Skill Studio does not read.
            let name_only = settings.overrides.get(name).map(String::as_str) == Some("name-only")
                || description.trim().is_empty();
            let name_width = claude_width(&format!("- {name}"));
            let full_width = if name_only {
                name_width
            } else {
                claude_width(&format!("- {name}: {description}"))
            };
            lines.push(ClaudeLine {
                name_width,
                full_width,
                fixed: name_only,
                score,
            });
            entries.push(ListingEntry {
                name: name.clone(),
                path: Some(skill.path.clone()),
                state: if preview.remainder.is_empty() {
                    ListingState::Described
                } else {
                    ListingState::Truncated
                },
                hidden_reason: None,
                shown_description_chars: claude_width(description),
                description_preview: Some(preview),
                full_description_chars: claude_width(&skill.description)
                    + skill
                        .when_to_use
                        .as_deref()
                        .map_or(0, |w| claude_width(w) + 3),
                usage_score: Some(score),
                observed: None,
                plugin: skill.plugin.clone(),
                scanned: true,
                observed_description_chars: None,
                invocation_mismatch: None,
            });
        } else if let Some(facts) = unscanned.get(name) {
            let name_width = claude_width(&format!("- {name}"));
            let name_only = settings.overrides.get(name).map(String::as_str) == Some("name-only");
            let full_width = if name_only {
                name_width
            } else {
                facts.full_width.unwrap_or(name_width)
            };
            lines.push(ClaudeLine {
                name_width,
                full_width,
                // Never seen without a description: bundled, always whole.
                // Never seen with one: its length is unknown, so it stays a name.
                fixed: name_only || !(facts.seen_name_only && facts.full_width.is_some()),
                score,
            });
            let description = full_width.saturating_sub(name_width + 2);
            entries.push(ListingEntry {
                name: name.clone(),
                path: None,
                state: ListingState::Described,
                hidden_reason: None,
                description_preview: None,
                shown_description_chars: description,
                full_description_chars: description,
                usage_score: Some(score),
                observed: None,
                plugin: None,
                scanned: false,
                observed_description_chars: None,
                invocation_mismatch: None,
            });
        }
    }
    ClaudeEntries {
        lines,
        listed: entries,
        hidden,
        unscanned_count: unscanned.len(),
        unclassified_count,
    }
}

pub(crate) struct ClaudeListingCost {
    pub budget: ClaudeBudget,
    pub entries: Vec<(String, u64)>,
    pub coverage_note: Option<String>,
}

/// Use the same visible names and pre-budget line widths as the listing preview.
/// Doctor already has an inventory of the configured projects from its diagnosis.
pub(crate) fn claude_listing_cost(
    rt: &Runtime,
    inventory: &crate::dto::Inventory,
    facts: &crate::harness::HarnessFacts,
    scope: &RootScope,
    recordings: &mut ClaudeRecordings,
    reads: &mut DeploymentReads,
) -> Result<ClaudeListingCost, CoreError> {
    let history = recordings.newest(rt, scope);
    let settings = claude_settings(rt, scope)?;
    let observed_model = history.first().and_then(|r| r.session.model.as_deref());
    let budget = claude_budget(rt, &settings, observed_model, None, None);
    let skills = listed_skills_reusing(reads, rt, inventory, facts, scope, Some(&settings))?;
    let plan = claude_entries(
        rt,
        inventory,
        skills,
        scope,
        &settings,
        &history,
        &BTreeMap::new(),
    );
    let coverage_note = if history.is_empty() {
        Some("No recorded Claude Code listing was found. This count omits synced and bundled entries.".into())
    } else if plan.unclassified_count > 0 {
        Some(unclassified_note(plan.unclassified_count))
    } else if plan.listed.iter().zip(&plan.lines).any(|(entry, line)| {
        !entry.scanned
            && line.name_width == line.full_width
            && settings.overrides.get(&entry.name).map(String::as_str) != Some("name-only")
    }) {
        Some("Some recorded entries were seen only by name. Their descriptions could use additional budget.".into())
    } else {
        None
    };
    let entries = plan
        .listed
        .into_iter()
        .zip(plan.lines)
        .map(|(entry, line)| (entry.name, line.full_width))
        .collect();
    Ok(ClaudeListingCost {
        budget,
        entries,
        coverage_note,
    })
}

fn claude_listing(
    rt: &Runtime,
    inventory: &crate::dto::Inventory,
    facts: &crate::harness::HarnessFacts,
    scope: &RootScope,
    req: &ListingRequest,
    history: &[Arc<RecordedListing>],
) -> Result<HarnessListing, CoreError> {
    let settings = claude_settings(rt, scope)?;
    let recorded = history.first();
    let budget = claude_budget(
        rt,
        &settings,
        recorded.and_then(|r| r.session.model.as_deref()),
        req.claude_budget_fraction,
        req.claude_context_window_tokens,
    );
    let skills = listed_skills(rt, inventory, facts, scope, Some(&settings))?;
    let ClaudeEntries {
        lines,
        listed: mut entries,
        mut hidden,
        unscanned_count,
        unclassified_count,
    } = claude_entries(
        rt,
        inventory,
        skills,
        scope,
        &settings,
        history,
        &claude_scores(rt),
    );
    let kept = claude_allocate(&lines, budget.chars);
    for ((entry, kept), line) in entries.iter_mut().zip(&kept).zip(&lines) {
        if !kept || line.full_width == line.name_width {
            entry.state = ListingState::NameOnly;
            entry.shown_description_chars = 0;
            entry.description_preview = None;
        }
    }
    if let Some(recorded) = recorded {
        let observed: BTreeMap<&str, bool> = recorded
            .lines
            .iter()
            .map(|(n, d, _)| (n.as_str(), *d))
            .collect();
        for entry in entries.iter_mut().chain(hidden.iter_mut()) {
            entry.observed = Some(match observed.get(entry.name.as_str()) {
                Some(true) => ListingState::Described,
                Some(false) => ListingState::NameOnly,
                None => ListingState::Hidden,
            });
        }
    }
    let full_size =
        lines.iter().map(|l| l.full_width).sum::<u64>() + lines.len().saturating_sub(1) as u64;
    let mut notes = vec![
        "Claude Code drops descriptions of the least-used skills first: uses in ~/.claude.json skillUsage, halved every 7 days, never below 10%.".to_string(),
        "Skills with the same score keep listing order. The order comes from the last recorded session; skills it did not list are placed by name, which is inferred.".to_string(),
    ];
    if unclassified_count > 0 {
        notes.push(unclassified_note(unclassified_count));
    }
    if unscanned_count > 0 {
        notes.push(format!(
            "{unscanned_count} entries that Skill Studio does not scan (bundled skills, plugin commands, MCP prompts) are sized from the last 20 recorded sessions. One never seen with a description stays a name."
        ));
    }
    if recorded.is_none() {
        notes.push("No recorded session was found, so bundled skills are not counted.".into());
    }
    let requested = req.claude_budget_fraction;
    // The file that supplies the value now; a project layer overrides the user file.
    let claude_file = configured_path(settings.fraction.as_ref(), &settings.user_path);
    let setting = ListingSetting {
        key: "skillListingBudgetFraction".into(),
        current: settings.fraction.as_ref().map(|(f, _)| f.to_string()),
        file: claude_file.clone(),
        chezmoi_source: chezmoi_source(rt, &claude_file),
        edit_revision: None,
        snippet: format!(
            "\"skillListingBudgetFraction\": {}",
            requested.unwrap_or(budget.fraction)
        ),
    };
    entries.extend(hidden);
    Ok(HarnessListing {
        base_prompt_skills: None,
        evidence: ListingEvidence::Preview,
        harness: facts.id.clone(),
        scope: scope.clone(),
        budget: Some(budget.chars),
        budget_unit: "characters".into(),
        full_size,
        budget_source: format!(
            "{} of {} tokens at {} characters per token ({})",
            budget.fraction, budget.context_tokens, budget.chars_per_token, budget.fraction_source
        ),
        context_window_tokens: Some(budget.context_tokens),
        configured_model: settings
            .model
            .zip(settings.model_file)
            .map(|(name, file)| ConfiguredListingModel { name, file }),
        description_char_limit: Some(settings.max_desc_chars),
        description_limit_setting: Some({
            let file = settings
                .max_desc_file
                .as_ref()
                .unwrap_or(&settings.user_path);
            ListingSetting {
                key: "skillListingMaxDescChars".into(),
                current: settings
                    .max_desc_file
                    .as_ref()
                    .map(|_| settings.max_desc_chars.to_string()),
                chezmoi_source: chezmoi_source(rt, file),
                file: file.clone(),
                edit_revision: None,
                snippet: format!("\"skillListingMaxDescChars\": {}", settings.max_desc_chars),
            }
            .with_edit_revision(rt)
        }),
        context_source: budget.context_source,
        uses_default_context_window: budget.default_context,
        notes,
        setting: Some(setting.with_edit_revision(rt)),
        observed_session: recorded.map(|r| r.session.clone()),
        thresholds: None,
        entries,
    })
}

// ---------------------------------------------------------------------------
// Codex
// ---------------------------------------------------------------------------

/// One line of Codex's listing: `- {name}: {description} (file: {path})`.
#[derive(Debug, Clone)]
pub(crate) struct CodexLine {
    pub name: String,
    /// Description after the 1024-character cap.
    pub description: Vec<char>,
    /// Absolute `SKILL.md` path, or `rN/...` once aliased.
    pub locator: String,
}

impl CodexLine {
    fn render(&self, chars: usize) -> String {
        if chars == 0 {
            format!("- {}: (file: {})", self.name, self.locator)
        } else {
            let text: String = self.description[..chars].iter().collect();
            format!("- {}: {text} (file: {})", self.name, self.locator)
        }
    }

    /// Cost with the trailing newline: `(bytes + 3) / 4` tokens, or chars.
    fn cost(&self, chars: usize, limit: CodexLimit) -> u64 {
        codex_cost(&format!("{}\n", self.render(chars)), limit)
    }
}

fn codex_cost(text: &str, limit: CodexLimit) -> u64 {
    match limit {
        CodexLimit::Tokens(_) => (text.len() as u64).div_ceil(4),
        CodexLimit::Chars(_) => text.chars().count() as u64,
    }
}

fn codex_limit_value(limit: CodexLimit) -> u64 {
    match limit {
        CodexLimit::Tokens(v) | CodexLimit::Chars(v) => v,
    }
}

fn with_limit(limit: CodexLimit, value: u64) -> CodexLimit {
    match limit {
        CodexLimit::Tokens(_) => CodexLimit::Tokens(value),
        CodexLimit::Chars(_) => CodexLimit::Chars(value),
    }
}

/// Description characters each line keeps, or `None` when it is omitted.
/// Mirrors `allocate_skill_lines` in Codex 0.170.0
/// `ext/skills/src/render.rs`. Host skills render with the core-compatible
/// policy: system, repository, then user skills by name, `description`
/// rather than `short-description`, and no omission line. Real sessions
/// show all three, including at budgets that leave skills out.
pub(crate) fn codex_allocate(lines: &[CodexLine], limit: CodexLimit) -> Vec<Option<usize>> {
    let max = codex_limit_value(limit);
    let full: u64 = lines
        .iter()
        .map(|l| l.cost(l.description.len(), limit))
        .sum();
    if full <= max {
        return lines.iter().map(|l| Some(l.description.len())).collect();
    }
    let minimum: u64 = lines.iter().map(|l| l.cost(0, limit)).sum();
    if minimum <= max {
        // Round robin: one more character per line per pass, while it fits.
        let mut alloc = vec![0usize; lines.len()];
        let mut current: Vec<u64> = lines.iter().map(|l| l.cost(0, limit)).collect();
        let mut left = max - minimum;
        loop {
            let mut changed = false;
            for (i, line) in lines.iter().enumerate() {
                if alloc[i] >= line.description.len() {
                    continue;
                }
                let next = line.cost(alloc[i] + 1, limit);
                let delta = next - current[i];
                if delta <= left {
                    alloc[i] += 1;
                    current[i] = next;
                    left -= delta;
                    changed = true;
                }
            }
            if !changed {
                break;
            }
        }
        return alloc.into_iter().map(Some).collect();
    }
    let mut used = 0;
    lines
        .iter()
        .map(|l| {
            let next = used + l.cost(0, limit);
            if next <= max {
                used = next;
                Some(0)
            } else {
                None
            }
        })
        .collect()
}

/// `### Skills` intro when entries carry absolute paths.
const CODEX_INTRO_ABSOLUTE: &str = "A skill is a set of instructions provided through a `SKILL.md` source. Below is the list of skills that can be used. Each entry includes a name, description, and source locator. `file` locators are on the host filesystem, `executor package` locators are owned by their execution environment, `cloud package` locators are opaque package identifiers, and `custom resource` locators use their provider's access mechanism.";
/// `### Skills` intro when entries carry `rN/...` short paths.
const CODEX_INTRO_ALIASES: &str = "A skill is a set of local instructions to follow that is stored in a `SKILL.md` file. Below is the list of skills that can be used. Each entry includes a name, description, and a short path that can be expanded into an absolute path using the skill roots table.";

/// `render_available_skills_body` without skill lines.
fn codex_body(intro: &str, root_lines: &[String]) -> String {
    let mut lines = vec!["## Skills".to_string(), intro.to_string()];
    if !root_lines.is_empty() {
        lines.push("### Skill roots".into());
        lines.extend(root_lines.iter().cloned());
    }
    lines.push("### Available skills".into());
    format!("\n{}\n", lines.join("\n"))
}

/// `plugins/cache/<marketplace>` above a plugin skill root.
fn plugin_marketplace_base(path: &Path) -> Option<PathBuf> {
    let mut candidate = path;
    while let Some(parent) = candidate.parent() {
        if parent.file_name()? == "cache" && parent.parent()?.file_name()? == "plugins" {
            return Some(candidate.to_path_buf());
        }
        candidate = parent;
    }
    None
}

/// `plugins/cache/<marketplace>/<plugin>/<version>` above a plugin skill root.
fn plugin_version_base(path: &Path) -> Option<PathBuf> {
    let base = plugin_marketplace_base(path)?;
    let mut rest = path.strip_prefix(&base).ok()?.components();
    let plugin = rest.next()?;
    let version = rest.next()?;
    Some(base.join(plugin).join(version))
}

/// The alias roots, mirroring `shared_host_alias_roots`: a plugin version
/// with one skill shares its marketplace folder as the root.
fn codex_alias_roots(skill_roots: &[PathBuf]) -> Vec<PathBuf> {
    let mut per_version: BTreeMap<PathBuf, usize> = BTreeMap::new();
    for root in skill_roots {
        if let Some(version) = plugin_version_base(root) {
            *per_version.entry(version).or_default() += 1;
        }
    }
    skill_roots
        .iter()
        .map(|root| match plugin_version_base(root) {
            Some(version) if per_version.get(&version).copied().unwrap_or(0) <= 1 => {
                plugin_marketplace_base(root).unwrap_or_else(|| root.clone())
            }
            _ => root.clone(),
        })
        .collect()
}

/// One rendering of the listing: absolute paths, or short paths plus the
/// roots table.
struct CodexRender {
    lines: Vec<CodexLine>,
    roots_cost: u64,
    alloc: Vec<Option<usize>>,
}

impl CodexRender {
    fn included(&self) -> usize {
        self.alloc.iter().filter(|a| a.is_some()).count()
    }

    fn cut_chars(&self) -> usize {
        self.lines
            .iter()
            .zip(&self.alloc)
            .map(|(l, a)| l.description.len() - a.unwrap_or(0))
            .sum()
    }

    /// Every line Codex emits, the roots table included.
    fn cost(&self, limit: CodexLimit) -> u64 {
        self.roots_cost
            + self
                .lines
                .iter()
                .zip(&self.alloc)
                .filter_map(|(l, a)| a.map(|a| l.cost(a, limit)))
                .sum::<u64>()
    }

    /// `aliased_render_is_better`: more skills, then fewer cut characters,
    /// then a lower cost.
    fn better_than(&self, other: &Self, limit: CodexLimit) -> bool {
        (
            self.included(),
            std::cmp::Reverse(self.cut_chars()),
            std::cmp::Reverse(self.cost(limit)),
        ) > (
            other.included(),
            std::cmp::Reverse(other.cut_chars()),
            std::cmp::Reverse(other.cost(limit)),
        )
    }
}

/// One skill in the order Codex lists it.
struct CodexSkill {
    name: String,
    description: String,
    skill_md: PathBuf,
    /// The discovery root the skill was found in.
    root: PathBuf,
    /// System skills, then repository skills, then user skills.
    rank: u8,
    entry: ListingEntry,
}

const CODEX_DESCRIPTION_CAP: usize = 1024;
const CODEX_PREFIX_BEFORE_ELLIPSIS: usize = CODEX_DESCRIPTION_CAP - 3;

fn codex_description_state(shown: u64, full: u64) -> ListingState {
    if shown == 0 {
        ListingState::NameOnly
    } else if shown < full {
        ListingState::Truncated
    } else {
        ListingState::Described
    }
}

/// Renders `skills` both ways and keeps the better one, as Codex does.
/// `known_roots` gives the alias order a recorded session used.
fn codex_render(skills: &[CodexSkill], limit: CodexLimit, known_roots: &[PathBuf]) -> CodexRender {
    let base_lines: Vec<CodexLine> = skills
        .iter()
        .map(|s| {
            let chars: Vec<char> = s.description.chars().collect();
            CodexLine {
                name: s.name.clone(),
                description: if chars.len() > CODEX_DESCRIPTION_CAP {
                    chars[..CODEX_PREFIX_BEFORE_ELLIPSIS]
                        .iter()
                        .copied()
                        .chain("...".chars())
                        .collect()
                } else {
                    chars
                },
                locator: s.skill_md.to_string_lossy().into_owned(),
            }
        })
        .collect();
    let absolute = CodexRender {
        alloc: codex_allocate(&base_lines, limit),
        lines: base_lines.clone(),
        roots_cost: 0,
    };
    // Alias plan: recorded order first, then roots in listing order.
    let roots = codex_alias_roots(&skills.iter().map(|s| s.root.clone()).collect::<Vec<_>>());
    let mut plan: Vec<PathBuf> = known_roots.to_vec();
    for root in &roots {
        if !plan.contains(root) {
            plan.push(root.clone());
        }
    }
    let mut used = BTreeSet::new();
    let lines: Vec<CodexLine> = base_lines
        .into_iter()
        .map(|mut line| {
            let best = plan
                .iter()
                .enumerate()
                .filter(|(_, root)| {
                    line.locator
                        .strip_prefix(root.to_string_lossy().trim_end_matches('/'))
                        .is_some_and(|rest| rest.starts_with('/'))
                })
                .max_by_key(|(_, root)| root.as_os_str().len());
            if let Some((index, root)) = best {
                let rest =
                    line.locator[root.to_string_lossy().trim_end_matches('/').len()..].to_string();
                line.locator = format!("r{index}{rest}");
                used.insert(index);
            }
            line
        })
        .collect();
    let root_lines: Vec<String> = used
        .iter()
        .map(|i| format!("- `r{i}` = `{}`", plan[*i].display()))
        .collect();
    let roots_cost = codex_cost(&codex_body(CODEX_INTRO_ALIASES, &root_lines), limit)
        .saturating_sub(codex_cost(&codex_body(CODEX_INTRO_ABSOLUTE, &[]), limit));
    let max = codex_limit_value(limit);
    if root_lines.is_empty() || roots_cost >= max {
        return absolute;
    }
    let aliased = CodexRender {
        alloc: codex_allocate(&lines, with_limit(limit, max - roots_cost)),
        lines,
        roots_cost,
    };
    if aliased.better_than(&absolute, limit) {
        aliased
    } else {
        absolute
    }
}

/// One entry of a listing a Codex session recorded.
#[derive(Debug, Clone)]
pub(crate) struct CodexRecordedEntry {
    pub name: String,
    pub description: String,
    /// The `SKILL.md` path, with the alias expanded.
    pub skill_md: PathBuf,
    /// The alias root the path used, when it used one.
    pub root: Option<PathBuf>,
}

/// The listing one Codex session recorded.
pub(crate) struct CodexRecorded {
    pub session: ObservedSession,
    /// Working folder of the session.
    pub cwd: Option<String>,
    /// `model_context_window` the session ran with.
    pub context_window: Option<u64>,
    /// The skill roots table, in alias order.
    pub roots: Vec<PathBuf>,
    pub entries: Vec<CodexRecordedEntry>,
    /// True when the listing left no skill out: no omission line, and some
    /// description kept. Only then does a missing plugin mean Codex did not
    /// load it.
    pub complete: bool,
}

/// Parses the `<skills_instructions>` text: the roots table and the
/// `### Available skills` entries.
pub(crate) fn parse_codex_block(block: &str) -> (Vec<(String, PathBuf)>, Vec<CodexRecordedEntry>) {
    let mut roots: Vec<(String, PathBuf)> = Vec::new();
    let mut entries = Vec::new();
    let mut in_skills = false;
    for line in block.lines() {
        if line.starts_with("### Available skills") {
            in_skills = true;
            continue;
        }
        if line.starts_with("</skills_instructions>") {
            break;
        }
        let Some(rest) = line.strip_prefix("- ") else {
            continue;
        };
        if !in_skills {
            // - `r0` = `/path`
            if let Some((alias, path)) = rest
                .strip_prefix('`')
                .and_then(|r| r.split_once("` = `"))
                .and_then(|(a, p)| Some((a, p.strip_suffix('`')?)))
            {
                roots.push((alias.to_string(), PathBuf::from(path)));
            }
            continue;
        }
        let Some((head, locator)) = rest.rsplit_once(" (file: ") else {
            continue;
        };
        let locator = locator.strip_suffix(')').unwrap_or(locator);
        let (name, description) = head
            .split_once(": ")
            .unwrap_or((head.trim_end_matches(':'), ""));
        let (skill_md, root) = match locator.split_once('/') {
            Some((alias, suffix)) if roots.iter().any(|(a, _)| a == alias) => {
                let root = roots
                    .iter()
                    .find(|(a, _)| a == alias)
                    .map(|(_, p)| p.clone());
                (root.clone().unwrap_or_default().join(suffix), root)
            }
            _ => (PathBuf::from(locator), None),
        };
        entries.push(CodexRecordedEntry {
            name: name.to_string(),
            description: description.to_string(),
            skill_md,
            root,
        });
    }
    (roots, entries)
}

fn read_codex_recorded(rt: &Runtime, path: &Path) -> Option<CodexRecorded> {
    let (bytes, _) = rt.ports.fs.read_prefix(path, 4 * 1024 * 1024).ok()?;
    let text = String::from_utf8_lossy(&bytes);
    let mut cwd = None;
    let mut at = None;
    let mut model = None;
    let mut window = None;
    let mut block = None;
    for line in text.lines() {
        let wanted = (cwd.is_none() && line.contains("\"session_meta\""))
            || (model.is_none() && line.contains("\"turn_context\""))
            || (block.is_none() && line.contains("<skills_instructions>"))
            || (window.is_none() && line.contains("\"model_context_window\""));
        if !wanted {
            continue;
        }
        let Ok(row) = serde_json::from_str::<serde_json::Value>(line) else {
            continue;
        };
        let payload = &row["payload"];
        // `task_started` (and some `turn_context` lines) carry the window.
        if window.is_none() {
            window = payload["model_context_window"].as_u64();
        }
        match row["type"].as_str() {
            Some("session_meta") => {
                cwd = payload["cwd"].as_str().map(str::to_string);
                at = payload["timestamp"].as_str().map(str::to_string);
            }
            Some("turn_context") => model = payload["model"].as_str().map(str::to_string),
            Some("response_item")
                if payload["type"] == "message" && payload["role"] == "developer" =>
            {
                block = payload["content"].as_array().and_then(|blocks| {
                    blocks.iter().find_map(|b| {
                        let text = b["text"].as_str()?;
                        Some(text[text.find("<skills_instructions>")?..].to_string())
                    })
                });
            }
            _ => {}
        }
        if cwd.is_some() && model.is_some() && block.is_some() && window.is_some() {
            break;
        }
    }
    let block = block?;
    let (roots, entries) = parse_codex_block(&block);
    // Only the names-only tier leaves skills out, and it keeps no description.
    let complete = entries.iter().any(|e| !e.description.is_empty());
    Some(CodexRecorded {
        context_window: window,
        complete,
        session: ObservedSession {
            transcript: path.to_path_buf(),
            at,
            model,
            listed: entries.len(),
            described: entries.iter().filter(|e| !e.description.is_empty()).count(),
        },
        cwd,
        roots: roots.into_iter().map(|(_, p)| p).collect(),
        entries,
    })
}

/// The newest listing a Codex session recorded for `scope`, skipping
/// sessions in temporary folders. A project scope needs a session in that
/// project.
fn newest_codex_recorded(rt: &Runtime, scope: &RootScope) -> Option<CodexRecorded> {
    let files = crate::skill_sessions::newest(
        crate::skill_sessions::codex_rollouts(rt),
        chrono::DateTime::<chrono::Utc>::MIN_UTC,
        usize::MAX,
    );
    let home_agents = rt.scope.global_root_path(Path::new(".agents"));
    // Skips sessions in temporary folders and, for a project, other
    // projects' sessions. For the global listing, a session whose folder
    // adds repository skills compares less well, so the newest session
    // without any is preferred, within the 20 newest that fit.
    let fitting: Vec<CodexRecorded> = files
        .into_iter()
        .filter_map(|path| read_codex_recorded(rt, &path))
        .filter(|recorded| {
            recorded.cwd.as_deref().is_some_and(|cwd| {
                let fits = match scope {
                    RootScope::Global => true,
                    RootScope::Project(p) => Path::new(cwd) == p.0,
                };
                fits && !crate::skill_sessions::temporary_dir(rt, cwd)
            })
        })
        .take(20)
        .collect();
    let has_repo_skills = |r: &CodexRecorded| {
        r.cwd.as_deref().map(PathBuf::from).is_some_and(|cwd| {
            !home_agents.starts_with(&cwd)
                && !rt.scope.codex_home.starts_with(&cwd)
                && r.entries.iter().any(|e| e.skill_md.starts_with(&cwd))
        })
    };
    let pick = match scope {
        RootScope::Global => fitting
            .iter()
            .position(|r| !has_repo_skills(r))
            .unwrap_or(0),
        RootScope::Project(_) => 0,
    };
    fitting.into_iter().nth(pick)
}

/// The newest complete listing in any session (eval runs included): which
/// plugins this Codex install loads does not depend on the folder.
fn newest_complete_codex_recorded(rt: &Runtime) -> Option<CodexRecorded> {
    crate::skill_sessions::newest(
        crate::skill_sessions::codex_rollouts(rt),
        chrono::DateTime::<chrono::Utc>::MIN_UTC,
        usize::MAX,
    )
    .into_iter()
    .take(50)
    .filter_map(|path| read_codex_recorded(rt, &path))
    .find(|recorded| recorded.complete)
}

/// The description a `SKILL.md` gives, read the way Codex reads it.
/// Reads only files inside the home folder: the path comes from a session log.
fn codex_description(rt: &Runtime, skill_md: &Path) -> Option<String> {
    let file = rt.ports.fs.canonicalize(skill_md).ok()?;
    let home = rt.ports.fs.canonicalize(&rt.scope.home.lexical).ok()?;
    if !file.starts_with(home) {
        return None;
    }
    let bytes = rt.ports.fs.read_capped(skill_md, 256 * 1024).ok()?;
    let folder = skill_md
        .parent()?
        .file_name()?
        .to_string_lossy()
        .into_owned();
    crate::listing_cost::codex_frontmatter(&String::from_utf8_lossy(&bytes), &folder)
        .map(|(_, d)| d)
}

fn codex_listing(
    rt: &Runtime,
    inventory: &crate::dto::Inventory,
    facts: &crate::harness::HarnessFacts,
    scope: &RootScope,
    req: &ListingRequest,
) -> Result<HarnessListing, CoreError> {
    let settings = codex_listing_settings(rt, scope)?;
    let recorded = match &req.codex_transcript {
        Some(path) => {
            // Only a rollout inside this home's Codex session folders, after
            // resolving links and `..`.
            let file = rt.ports.fs.canonicalize(path).ok();
            let rollout = file.as_ref().is_some_and(|file| {
                file.file_name()
                    .is_some_and(|n| n.to_string_lossy().starts_with("rollout-"))
                    && file.extension().is_some_and(|e| e == "jsonl")
                    && ["sessions", "archived_sessions"].iter().any(|dir| {
                        rt.ports
                            .fs
                            .canonicalize(&rt.scope.codex_home.join(dir))
                            .is_ok_and(|root| file.starts_with(root))
                    })
            });
            if !rollout {
                return Err(CoreError::new(
                    ErrorCode::InvalidRequest,
                    "The rollout must be a Codex session file in this home (sessions/**/rollout-*.jsonl)",
                )
                .at(path));
            }
            Some(read_codex_recorded(rt, path).ok_or_else(|| {
                CoreError::new(
                    ErrorCode::InvalidRequest,
                    "No skill listing in this rollout",
                )
                .at(path)
            })?)
        }
        None => newest_codex_recorded(rt, scope),
    };
    let budget = codex_budget(
        rt,
        &settings,
        req.codex_max_context_tokens,
        // The session's model window from Codex's model cache (500000 for
        // gpt-6.1-sol gives the 10000 tokens real sessions show); the
        // smaller `model_context_window` a session logs is the usable part.
        recorded.as_ref().and_then(|r| {
            let transcript = r.session.transcript.display();
            r.session
                .model
                .as_deref()
                .and_then(|m| {
                    crate::listing_cost::codex_model_window(rt, m).map(|(v, _)| {
                        (
                            v,
                            format!("{m} context window of the newest session ({transcript})"),
                        )
                    })
                })
                .or_else(|| {
                    r.context_window
                        .map(|v| (v, format!("model_context_window logged in {transcript}")))
                })
        }),
    );
    // Compared after resolving links: a home can link `.codex/skills`.
    let system_root = rt
        .ports
        .fs
        .canonicalize(&rt.scope.codex_home.join("skills/.system"))
        .unwrap_or_else(|_| rt.scope.codex_home.join("skills/.system"));
    // Which plugins Codex loaded: a listing that left nothing out shows
    // them all. A listing that left skills out is not evidence, so the
    // newest complete one is used instead.
    let load_evidence = match &recorded {
        Some(r) if r.complete => None,
        _ => newest_complete_codex_recorded(rt),
    };
    let load_evidence = load_evidence
        .as_ref()
        .or(recorded.as_ref().filter(|r| r.complete));
    let mut hidden = Vec::new();
    let mut skills: Vec<CodexSkill> = Vec::new();
    for skill in listed_skills(rt, inventory, facts, scope, None)?.into_values() {
        // Codex names a plugin skill `plugin:name`.
        let name = match &skill.plugin {
            Some(plugin) => format!("{plugin}:{}", skill.name),
            None => skill.name.clone(),
        };
        if skill.hidden.is_some() {
            let mut entry = hidden_entry(&skill, name);
            if skill.hidden == Some("manual-only") {
                entry.hidden_reason = Some(
                    "manual-only: agents/openai.yaml sets allow_implicit_invocation: false".into(),
                );
            }
            hidden.push(entry);
            continue;
        }
        // Which installed plugins Codex loads depends on its marketplaces
        // and the app that starts it. A plugin with no skill in the newest
        // session's listing was not loaded there.
        let plugin_dir = skill
            .plugin
            .as_ref()
            .and_then(|_| plugin_version_base(skill.path.parent()?))
            .and_then(|version| version.parent().map(Path::to_path_buf));
        // The compared session listing a plugin's skill is positive
        // evidence that outweighs any other session.
        let listed_now = |dir: &PathBuf| {
            recorded
                .as_ref()
                .is_some_and(|r| r.entries.iter().any(|e| e.skill_md.starts_with(dir)))
        };
        if let (Some(dir), Some(evidence)) = (&plugin_dir, &load_evidence) {
            if !listed_now(dir) && !evidence.entries.iter().any(|e| e.skill_md.starts_with(dir)) {
                let mut entry = hidden_entry(&skill, name);
                entry.hidden_reason =
                    Some("plugin not loaded in the newest complete Codex session".into());
                hidden.push(entry);
                continue;
            }
        }
        let chars = skill.description.chars().count() as u64;
        // Codex prints paths with links resolved (a linked `~/.agents`
        // shows its target).
        let folder = rt
            .ports
            .fs
            .canonicalize(&skill.path)
            .unwrap_or_else(|_| skill.path.clone());
        skills.push(CodexSkill {
            rank: if skill.project_root { 2 } else { 3 },
            root: folder.parent().map(Path::to_path_buf).unwrap_or_default(),
            skill_md: folder.join("SKILL.md"),
            entry: ListingEntry {
                name: name.clone(),
                path: Some(skill.path.clone()),
                state: ListingState::Described,
                hidden_reason: None,
                description_preview: None,
                shown_description_chars: chars,
                full_description_chars: chars,
                usage_score: None,
                observed: None,
                plugin: skill.plugin.clone(),
                scanned: true,
                observed_description_chars: None,
                invocation_mismatch: skill.claude_manual.then(|| {
                    format!(
                        "Manual-only in Claude Code (disable-model-invocation), but Codex lists it: Codex reads only policy.allow_implicit_invocation in agents/openai.yaml. Run `skill-studio invocation {} --manual` to set both.",
                        skill.name
                    )
                }),
            },
            name,
            description: skill.description,
        });
    }
    // Entries Skill Studio does not scan (Codex system skills, skills in
    // nested folders) come from the newest recorded session, with the
    // description read from their SKILL.md.
    let mut unscanned = 0usize;
    if let Some(recorded) = &recorded {
        let known: BTreeSet<PathBuf> = skills
            .iter()
            .flat_map(|s| {
                let real = rt.ports.fs.canonicalize(&s.skill_md).ok();
                std::iter::once(s.skill_md.clone()).chain(real)
            })
            .chain(
                hidden
                    .iter()
                    .filter_map(|h| h.path.as_ref().map(|p| p.join("SKILL.md"))),
            )
            .collect();
        // Repository skills of the recorded session (under its working
        // folder) are not global entries. A session started in the home
        // folder has none.
        let home_agents = rt.scope.global_root_path(Path::new(".agents"));
        let session_repo =
            recorded.cwd.as_deref().map(PathBuf::from).filter(|cwd| {
                !home_agents.starts_with(cwd) && !rt.scope.codex_home.starts_with(cwd)
            });
        // A comparison with one chosen session keeps its repository skills.
        let repo = match scope {
            RootScope::Global if req.codex_transcript.is_none() => session_repo.clone(),
            _ => None,
        };
        // Plugins with a scanned skill: the scanned version is the one
        // installed now; a recorded older version is not listed again.
        let scanned_plugins: BTreeSet<PathBuf> = skills
            .iter()
            .filter_map(|s| plugin_version_base(s.skill_md.parent()?.parent()?))
            .filter_map(|v| v.parent().map(Path::to_path_buf))
            .collect();
        // A listing that left skills out does not show them all; the newest
        // complete listing adds the rest, without its own repository skills.
        let evidence_repo = load_evidence
            .and_then(|e| e.cwd.as_deref())
            .map(PathBuf::from)
            .filter(|cwd| !home_agents.starts_with(cwd) && !rt.scope.codex_home.starts_with(cwd));
        let extra = load_evidence
            .filter(|_| !recorded.complete)
            .map(|e| e.entries.as_slice())
            .unwrap_or_default()
            .iter()
            .filter(|e| {
                !evidence_repo
                    .as_ref()
                    .is_some_and(|r| e.skill_md.starts_with(r))
            });
        let mut seen = BTreeSet::new();
        for entry in recorded.entries.iter().chain(extra) {
            if !seen.insert(entry.skill_md.clone()) {
                continue;
            }
            if entry
                .skill_md
                .parent()
                .and_then(Path::parent)
                .and_then(plugin_version_base)
                .and_then(|v| v.parent().map(Path::to_path_buf))
                .is_some_and(|dir| scanned_plugins.contains(&dir))
            {
                continue;
            }
            let real = rt.ports.fs.canonicalize(&entry.skill_md).ok();
            if known.contains(&entry.skill_md) || real.as_ref().is_some_and(|r| known.contains(r)) {
                continue;
            }
            // A repository skill of the recorded session is not a global entry.
            if repo.as_ref().is_some_and(|r| entry.skill_md.starts_with(r)) {
                continue;
            }
            let description =
                codex_description(rt, &entry.skill_md).unwrap_or_else(|| entry.description.clone());
            let chars = description.chars().count() as u64;
            unscanned += 1;
            skills.push(CodexSkill {
                name: entry.name.clone(),
                rank: if rt
                    .ports
                    .fs
                    .canonicalize(&entry.skill_md)
                    .unwrap_or_else(|_| entry.skill_md.clone())
                    .starts_with(&system_root)
                {
                    0
                } else if session_repo
                    .as_ref()
                    .is_some_and(|r| entry.skill_md.starts_with(r))
                {
                    2
                } else {
                    3
                },
                root: entry.root.clone().unwrap_or_else(|| {
                    entry
                        .skill_md
                        .parent()
                        .and_then(Path::parent)
                        .map(Path::to_path_buf)
                        .unwrap_or_default()
                }),
                skill_md: entry.skill_md.clone(),
                entry: ListingEntry {
                    name: entry.name.clone(),
                    path: entry.skill_md.parent().map(Path::to_path_buf),
                    state: ListingState::Described,
                    hidden_reason: None,
                    description_preview: None,
                    shown_description_chars: chars,
                    full_description_chars: chars,
                    usage_score: None,
                    observed: None,
                    plugin: None,
                    scanned: false,
                    observed_description_chars: None,
                    invocation_mismatch: None,
                },
                description,
            });
        }
    }
    // Catalog order: system, then repository, then user skills; by name,
    // then path.
    skills.sort_by(|a, b| (a.rank, &a.name, &a.skill_md).cmp(&(b.rank, &b.name, &b.skill_md)));
    let known_roots = recorded
        .as_ref()
        .map(|r| r.roots.clone())
        .unwrap_or_default();
    let render = codex_render(&skills, budget.limit, &known_roots);
    let mut entries: Vec<ListingEntry> = Vec::new();
    for ((skill, line), alloc) in skills.iter().zip(&render.lines).zip(&render.alloc) {
        let mut entry = skill.entry.clone();
        let full = entry.full_description_chars as usize;
        entry.shown_description_chars = alloc.unwrap_or(0) as u64;
        entry.state = alloc.map_or(ListingState::Omitted, |n| {
            codex_description_state(n as u64, entry.full_description_chars)
        });
        if let Some(n) = *alloc {
            if n > 0 && entry.scanned {
                let source_chars = if full > CODEX_DESCRIPTION_CAP {
                    n.min(CODEX_PREFIX_BEFORE_ELLIPSIS)
                } else {
                    n
                };
                entry.description_preview = Some(ListingDescription {
                    shown: line.description[..n].iter().collect(),
                    remainder: skill.description.chars().skip(source_chars).collect(),
                });
            }
        }
        entries.push(entry);
    }
    if let Some(recorded) = &recorded {
        // Same-name skills in different files stay apart: match by file.
        let real = |p: &Path| {
            rt.ports
                .fs
                .canonicalize(p)
                .unwrap_or_else(|_| p.to_path_buf())
        };
        let observed: BTreeMap<PathBuf, u64> = recorded
            .entries
            .iter()
            .map(|e| (real(&e.skill_md), e.description.chars().count() as u64))
            .collect();
        for entry in entries.iter_mut().chain(hidden.iter_mut()) {
            let chars = entry
                .path
                .as_ref()
                .and_then(|p| observed.get(&real(&p.join("SKILL.md"))))
                .copied();
            entry.observed_description_chars = chars;
            entry.observed = Some(chars.map_or(ListingState::Hidden, |n| {
                codex_description_state(n, entry.full_description_chars)
            }));
        }
    }
    let limit = budget.limit;
    let (max, unit) = match limit {
        CodexLimit::Tokens(v) => (v, "tokens"),
        CodexLimit::Chars(v) => (v, "characters"),
    };
    let full_size: u64 = render.roots_cost
        + render
            .lines
            .iter()
            .map(|l| l.cost(l.description.len(), limit))
            .sum::<u64>();
    let names_only: u64 =
        render.roots_cost + render.lines.iter().map(|l| l.cost(0, limit)).sum::<u64>();
    let listed = render.included().max(1) as u64;
    let mut thresholds = ListingThresholds {
        tier: if full_size <= max {
            ListingTier::AllDescribed
        } else if names_only <= max {
            ListingTier::DescriptionsShortened
        } else {
            ListingTier::NamesOnly
        },
        full_cost: full_size,
        names_only_cost: names_only,
        roots_table_cost: render.roots_cost,
        average_line_cost: (names_only - render.roots_cost)
            .div_ceil(render.lines.len().max(1) as u64),
        average_description_chars: render
            .alloc
            .iter()
            .flatten()
            .map(|a| *a as u64)
            .sum::<u64>()
            / listed,
        cap: Some(10_000),
        summary: String::new(),
    };
    thresholds.summary = thresholds_summary(
        &thresholds,
        max,
        unit,
        render.lines.len() - render.included(),
    );
    let requested = req
        .codex_max_context_tokens
        .or(settings.max_context_tokens.as_ref().map(|(v, _)| *v));
    // The file that supplies the value now; a trusted project layer overrides the user file.
    let codex_file = configured_path(settings.max_context_tokens.as_ref(), &settings.user_path);
    let setting = ListingSetting {
        key: "skills.max_context_tokens".into(),
        current: settings
            .max_context_tokens
            .as_ref()
            .map(|(v, _)| v.to_string()),
        file: codex_file.clone(),
        chezmoi_source: chezmoi_source(rt, &codex_file),
        edit_revision: None,
        snippet: format!(
            "[skills]\nmax_context_tokens = {}",
            requested.unwrap_or(max).min(10_000)
        ),
    };
    let mut notes = vec![
        "Codex lists every skill with its description when they all fit. When they do not, it keeps every skill and cuts all descriptions to about the same length. When even names and paths do not fit, it drops every description and leaves out the skills at the end of the list.".to_string(),
        "Paths are short (r0/name/SKILL.md) when the skill roots table makes the listing cheaper; the table is charged too.".to_string(),
        "skills.max_context_tokens is capped at 10000 tokens. Codex ignores disable-model-invocation; only policy.allow_implicit_invocation: false in agents/openai.yaml hides a skill.".to_string(),
    ];
    if unscanned > 0 {
        notes.push(format!(
            "{unscanned} entries that Skill Studio does not scan (Codex system skills, skills in nested folders) come from the newest recorded session; their descriptions are read from their SKILL.md."
        ));
    }
    if recorded.is_none() {
        notes.push("No recorded Codex session was found, so Codex system skills are not counted and the alias order is inferred.".into());
    }
    entries.extend(hidden);
    Ok(HarnessListing {
        base_prompt_skills: None,
        evidence: ListingEvidence::Preview,
        harness: facts.id.clone(),
        scope: scope.clone(),
        budget: Some(max),
        budget_unit: unit.into(),
        full_size,
        budget_source: budget.source,
        context_window_tokens: budget.context_tokens,
        configured_model: settings
            .model
            .zip(settings.model_file)
            .map(|(name, file)| ConfiguredListingModel { name, file }),
        description_char_limit: Some(CODEX_DESCRIPTION_CAP),
        description_limit_setting: None,
        context_source: if budget.default_context {
            "unknown".into()
        } else {
            "model_context_window or ~/.codex/models_cache.json".into()
        },
        uses_default_context_window: budget.default_context,
        notes,
        setting: Some(setting.with_edit_revision(rt)),
        observed_session: recorded.map(|r| r.session),
        thresholds: Some(thresholds),
        entries,
    })
}

// ---------------------------------------------------------------------------
// chezmoi
// ---------------------------------------------------------------------------

fn configured_path<T>(value: Option<&(T, PathBuf)>, fallback: &Path) -> PathBuf {
    value.map_or_else(|| fallback.to_path_buf(), |(_, file)| file.clone())
}

/// Resolve an editable source for a known setting in an allowed session scope.
pub(crate) fn listing_setting_file(
    rt: &Runtime,
    project_path: Option<PathBuf>,
    key: &str,
) -> Result<PathBuf, CoreError> {
    let scopes = listing_scopes(
        rt,
        &ListingRequest {
            project_path,
            ..ListingRequest::default()
        },
    )?;
    let scope = scopes.last().unwrap_or(&RootScope::Global);
    let file = match key {
        "skillListingBudgetFraction" | "skillListingMaxDescChars" => {
            let settings = claude_settings(rt, scope)?;
            if key == "skillListingBudgetFraction" {
                configured_path(settings.fraction.as_ref(), &settings.user_path)
            } else {
                settings.max_desc_file.unwrap_or(settings.user_path)
            }
        }
        "skills.max_context_tokens" => {
            let settings = codex_listing_settings(rt, scope)?;
            configured_path(settings.max_context_tokens.as_ref(), &settings.user_path)
        }
        _ => {
            return Err(CoreError::new(
                ErrorCode::InvalidRequest,
                "Unknown listing setting",
            ))
        }
    };
    Ok(file)
}

/// Choose the owning source when an editor must open a setting.
pub fn listing_setting_source(
    rt: &Runtime,
    project: Option<PathBuf>,
    key: &str,
) -> Result<PathBuf, CoreError> {
    let file = listing_setting_file(rt, project, key)?;
    Ok(chezmoi_source(rt, &file).unwrap_or(file))
}

impl ListingSetting {
    fn with_edit_revision(mut self, rt: &Runtime) -> Self {
        if self.chezmoi_source.is_none() {
            self.edit_revision = crate::listing_setting_edit::editable_revision(rt, &self.file);
        }
        self
    }
}

/// The chezmoi source file for `target`, when `~/.local/share/chezmoi`
/// manages it. A direct edit of `target` is reverted on the next apply.
pub(crate) fn chezmoi_source(rt: &Runtime, target: &Path) -> Option<PathBuf> {
    let home = &rt.scope.home.lexical;
    let relative = target.strip_prefix(home).ok()?;
    let mut dir = home.join(".local/share/chezmoi");
    if let Ok(root) = rt.ports.fs.read_capped(&dir.join(".chezmoiroot"), 4096) {
        dir = dir.join(String::from_utf8_lossy(&root).trim());
    }
    for component in relative.components() {
        let wanted = component.as_os_str().to_string_lossy();
        let entry = rt
            .ports
            .fs
            .read_dir(&dir)
            .ok()?
            .into_iter()
            .find(|e| chezmoi_target_name(&e.name) == wanted)?;
        dir = dir.join(entry.name);
    }
    Some(dir)
}

/// Removes chezmoi's source attributes from one file or folder name.
fn chezmoi_target_name(source: &str) -> String {
    const PREFIXES: [&str; 17] = [
        "create_",
        "modify_",
        "remove_",
        "run_",
        "once_",
        "onchange_",
        "before_",
        "after_",
        "symlink_",
        "encrypted_",
        "private_",
        "readonly_",
        "empty_",
        "executable_",
        "exact_",
        "external_",
        "literal_",
    ];
    let mut name = source.strip_suffix(".tmpl").unwrap_or(source);
    while let Some(rest) = PREFIXES.iter().find_map(|p| name.strip_prefix(p)) {
        name = rest;
    }
    match name.strip_prefix("dot_") {
        Some(rest) => format!(".{rest}"),
        None => name.to_string(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn line(name: u64, full: u64, score: f64) -> ClaudeLine {
        ClaudeLine {
            name_width: name,
            full_width: full,
            fixed: false,
            score,
        }
    }

    #[test]
    fn claude_keeps_every_description_when_the_listing_fits() {
        let lines = [line(5, 20, 0.0), line(5, 30, 0.0)];
        assert_eq!(claude_allocate(&lines, 51), vec![true, true]);
    }

    #[test]
    fn claude_gives_descriptions_to_used_skills_first_and_skips_ones_that_do_not_fit() {
        // Base: 5 + 5 + 5 + 2 joins = 17. Budget 60 leaves 43.
        let lines = [line(5, 40, 0.0), line(5, 40, 3.0), line(5, 10, 0.0)];
        // Score 3 takes 35, leaving 8: the first zero-score line (35) does
        // not fit, the next one (5) does.
        assert_eq!(claude_allocate(&lines, 60), vec![false, true, true]);
    }

    #[test]
    fn claude_keeps_fixed_lines_whole_even_when_nothing_else_fits() {
        let mut fixed = line(5, 50, 0.0);
        fixed.fixed = true;
        assert_eq!(
            claude_allocate(&[fixed, line(5, 40, 9.0)], 10),
            vec![true, false]
        );
    }

    #[test]
    fn claude_cuts_long_descriptions_with_an_ellipsis_at_the_cap() {
        let skill = ListedSkill {
            name: "a".into(),
            plugin: None,
            description: "abcdef".into(),
            when_to_use: Some("go".into()),
            path: PathBuf::from("/a"),
            project_root: false,
            hidden: None,
            claude_manual: false,
        };
        assert_eq!(
            claude_description(&skill, 5),
            ListingDescription {
                shown: "abcd…".into(),
                remainder: "ef - go".into()
            }
        );
        assert_eq!(
            claude_description(&skill, 20),
            ListingDescription {
                shown: "abcdef - go".into(),
                remainder: String::new()
            }
        );
    }

    #[test]
    fn codex_counts_text_lost_to_its_per_skill_cap_as_shortened() {
        assert_eq!(codex_description_state(1024, 1400), ListingState::Truncated);
    }

    fn codex(name: &str, description: &str) -> CodexLine {
        CodexLine {
            name: name.into(),
            description: description.chars().collect(),
            locator: "/s/SKILL.md".into(),
        }
    }

    #[test]
    fn codex_shortens_every_description_before_it_drops_any_entry() {
        let lines = [codex("a", &"x".repeat(80)), codex("b", &"y".repeat(80))];
        let full: u64 = lines.iter().map(|l| l.cost(80, CodexLimit::Chars(0))).sum();
        let alloc = codex_allocate(&lines, CodexLimit::Chars(full - 40));
        assert_eq!(alloc, vec![Some(60), Some(60)]);
    }

    #[test]
    fn codex_omits_entries_from_the_end_when_names_alone_do_not_fit() {
        let lines = [codex("a", "x"), codex("b", "y"), codex("c", "z")];
        let name_cost = lines[0].cost(0, CodexLimit::Chars(0));
        let alloc = codex_allocate(&lines, CodexLimit::Chars(name_cost * 2));
        assert_eq!(alloc, vec![Some(0), Some(0), None]);
    }

    #[test]
    fn codex_quotes_a_value_with_a_colon_but_rejects_a_repeated_key() {
        use crate::listing_cost::codex_frontmatter;
        let repaired = codex_frontmatter(
            "---\nname: a\ndescription: Build for AWS:  ECS\n---\nbody",
            "f",
        );
        assert_eq!(repaired, Some(("a".into(), "Build for AWS: ECS".into())));
        let repeated = codex_frontmatter(
            "---\nname: a\ndescription: d\nmetadata:\n  x: 1\nmetadata:\n  y: 2\n---\n",
            "f",
        );
        assert_eq!(repeated, None);
        // Codex's typed fields: a name over 64 characters, or metadata that
        // is not a mapping, rejects the skill; no name falls back to the folder.
        let long = format!("---\nname: {}\ndescription: d\n---\n", "n".repeat(65));
        assert_eq!(codex_frontmatter(&long, "f"), None);
        assert_eq!(
            codex_frontmatter("---\ndescription: d\nmetadata: text\n---\n", "f"),
            None
        );
        assert_eq!(
            codex_frontmatter("---\ndescription: d\n---\n", "folder"),
            Some(("folder".into(), "d".into()))
        );
        // serde_yaml reads numbers and booleans as text, and refuses a
        // repeated key inside metadata too.
        assert_eq!(
            codex_frontmatter("---\nname: 123\ndescription: true\n---\n", "f"),
            Some(("123".into(), "true".into()))
        );
        assert_eq!(
            codex_frontmatter(
                "---\nname: a\ndescription: d\nmetadata:\n  short-description: x\n  short-description: y\n---\n",
                "f"
            ),
            None
        );
        assert_eq!(
            codex_frontmatter(
                "---\ndescription: d\nmetadata: {short-description: a, short-description: b}\n---\n",
                "f"
            ),
            None
        );
        // Keys repeated in separate list items, and scalar text, are kept.
        assert_eq!(
            codex_frontmatter(
                "---\nname: 0x10\ndescription: TRUE\nextra:\n  - label: a\n    value: x\n  - label: b\n    value: y\n---\n",
                "f"
            ),
            Some(("0x10".into(), "TRUE".into()))
        );
    }
    #[test]
    fn codex_shares_the_marketplace_root_for_a_plugin_with_one_skill() {
        let cache = PathBuf::from("/h/.codex/plugins/cache/m");
        let one = cache.join("p/1.0/skills");
        let many = cache.join("q/2.0/skills");
        let roots = codex_alias_roots(&[
            one,
            many.clone(),
            many.clone(),
            PathBuf::from("/h/.agents/skills"),
        ]);
        assert_eq!(
            roots,
            vec![
                cache,
                many.clone(),
                many,
                PathBuf::from("/h/.agents/skills")
            ]
        );
    }

    #[test]
    fn codex_block_parser_expands_short_paths_with_the_roots_table() {
        let (roots, entries) = parse_codex_block(
            "### Skill roots\n- `r0` = `/h/.agents/skills`\n### Available skills\n- a: Does a (file: r0/a/SKILL.md)\n- p:b: (file: /abs/b/SKILL.md)\n</skills_instructions>",
        );
        assert_eq!(roots.len(), 1);
        assert_eq!(
            entries[0].skill_md,
            PathBuf::from("/h/.agents/skills/a/SKILL.md")
        );
        assert_eq!(entries[0].description, "Does a");
        assert_eq!(
            (entries[1].name.as_str(), entries[1].description.as_str()),
            ("p:b", "")
        );
    }

    #[test]
    fn listing_parser_reads_multi_line_descriptions_as_one_entry() {
        let names = vec!["a".to_string(), "p:b".to_string(), "c".to_string()];
        let parsed = parse_listing("- a: one\nmore text\n- p:b\n- c (alias): two", &names);
        assert_eq!(
            parsed,
            vec![
                ("a".into(), Some("one\nmore text".into()), 17),
                ("p:b".into(), None, 5),
                ("c".into(), Some("two".into()), 16)
            ]
        );
    }

    #[test]
    fn chezmoi_names_lose_their_source_attributes() {
        assert_eq!(chezmoi_target_name("private_dot_claude"), ".claude");
        assert_eq!(
            chezmoi_target_name("private_settings.json.tmpl"),
            "settings.json"
        );
        assert_eq!(chezmoi_target_name("dot_codex"), ".codex");
    }

    #[test]
    fn claude_counts_new_models_at_three_characters_per_token() {
        use crate::listing_cost::claude_chars_per_token;
        assert_eq!(claude_chars_per_token("claude-opus-5-5"), 3);
        assert_eq!(claude_chars_per_token("claude-haiku-4-5-20251001"), 4);
        assert_eq!(claude_project_slug(Path::new("/a/b.c")), "-a-b-c");
    }
}
