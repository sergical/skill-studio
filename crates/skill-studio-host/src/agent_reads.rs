//! The schema 2 reads (`overview`, `skills`, `skill`) with their real-world
//! inputs: one scan, session history, links between skills, review dates
//! and, for one skill, its past changes. Gathered here and shared by the
//! builders in `skill_studio_core::agent`, so the MCP server and the CLI
//! give the same answer.

use std::collections::{BTreeMap, BTreeSet};
use std::path::Path;

use schemars::JsonSchema;
use serde::Serialize;
use skill_studio_core::agent::overview::{
    build_overview, saved_check_age, source_update_count, OverviewAnswer, SOURCE_UPDATES_NOTE,
    SOURCE_UPDATES_PARTIAL, SOURCE_UPDATES_UNAVAILABLE,
};
use skill_studio_core::agent::skill_detail::{
    build_skill_detail, find_skill, SkillAnswer, SkillDetailRecords,
};
use skill_studio_core::agent::skill_facts::{AgentReadInputs, DueReview, SkillStatus};
use skill_studio_core::agent::skills_list::{
    build_skills_list, configured_mismatches, conflicting_copies, SkillsAnswer, SkillsCountBy,
    SkillsRequest, SkillsSort,
};
use skill_studio_core::agent::usage::{UsageAnswer, UsageBy, UsageRequest, UsageWindow};
use skill_studio_core::agent::usage_compare::{build_usage_compare, CompareEvidence};
use skill_studio_core::agent::{AnswerDetail, AnswerPayload};
use skill_studio_core::dto::{Completeness, DeploymentDto, Inventory, ListEventsRequest};
use skill_studio_core::error::ErrorEntry;
use skill_studio_core::identity::{RootKind, SkillName};
use skill_studio_core::library::{AgentReadLibrary, LibraryUses};
use skill_studio_core::listing_visibility::{listing, ListingReport, ListingRequest};
use skill_studio_core::ops::{OpStatus, Operation, Outcome};
use skill_studio_core::ops_skill_links::{skill_links_by_name, NamedSkillLink};
use skill_studio_core::ports::{OpContext, Runtime};
use skill_studio_core::skill_uses::{SkillTriggerCounts, UsageObservation, HISTORY_DAYS};
use skill_studio_core::timing::{op_timing, step, steps_inside, StepTiming};
use skill_studio_core::view::ViewList;
use skill_studio_core::{CoreError, ErrorCode};

use crate::saved_update_check::{owner_updates, OwnerUpdates};
use crate::usage_report::{SkillUsage, UsageFilter};

/// One scan and what the reads need around it.
struct AgentReadData {
    inventory: Inventory,
    library: AgentReadLibrary,
    agents_with_history: BTreeSet<String>,
    history_status: BTreeMap<String, skill_studio_core::skill_health::HistoryStatus>,
    triggers: BTreeMap<String, BTreeMap<String, SkillTriggerCounts>>,
    links: Vec<NamedSkillLink>,
    review_due: BTreeMap<String, DueReview>,
    observations: Vec<UsageObservation>,
    review_dates: BTreeMap<String, chrono::NaiveDate>,
    window_days: u32,
    park_evidence_complete: bool,
    partial: bool,
    notes: Vec<String>,
}

impl AgentReadData {
    fn read_listing(&mut self, rt: &Runtime, ctx: &OpContext) -> Option<ListingReport> {
        listing(rt, ctx, &ListingRequest::default())
            .map_err(|error| {
                self.partial = true;
                self.notes.push(format!(
                    "Skill lists could not be estimated: {}",
                    error.text()
                ));
            })
            .ok()
    }

    fn evidence<'a>(
        &'a self,
        listing: Option<&'a ListingReport>,
        age: &'a dyn Fn(&[skill_studio_core::dto::DeploymentDto]) -> Option<u32>,
    ) -> CompareEvidence<'a> {
        CompareEvidence {
            triggers: &self.triggers,
            listing,
            days_here: age,
            complete: self.park_evidence_complete && listing.is_some(),
        }
    }

    fn inputs<'a>(&'a self, rt: &'a Runtime) -> AgentReadInputs<'a> {
        AgentReadInputs {
            live_scope: rt.scope.raw.kind == skill_studio_core::scope::ScopeKind::Live,
            inventory: &self.inventory,
            library: &self.library.report,
            copy_modes: &self.library.copy_modes,
            agents_with_history: &self.agents_with_history,
            history_status: &self.history_status,
            links: &self.links,
            review_due: &self.review_due,
            catalog: &rt.ports.catalog,
            window_days: self.window_days,
        }
    }
}

/// Scans once, reads history over the last 30 days (which agents have
/// readable history) and over `window_days` (uses), then links and review
/// dates. A part that cannot be read becomes a note and `partial`, not an
/// error. Files the time of each part, also when a later part fails.
fn gather_agent_read_data(
    rt: &Runtime,
    ctx: &OpContext,
    window_days: u32,
    with_links: bool,
    cache: Option<&Path>,
) -> Result<AgentReadData, CoreError> {
    let clock = rt.ports.clock.as_ref();
    let started = clock.monotonic();
    let mut steps = Vec::new();
    let data = gather_with_steps(rt, ctx, window_days, with_links, cache, &mut steps);
    ctx.record_timing(op_timing(clock, "agent_read", started, steps));
    data
}

fn gather_with_steps(
    rt: &Runtime,
    ctx: &OpContext,
    window_days: u32,
    with_links: bool,
    cache: Option<&Path>,
    steps: &mut Vec<StepTiming>,
) -> Result<AgentReadData, CoreError> {
    if !(1..=HISTORY_DAYS).contains(&window_days) {
        return Err(CoreError::new(
            ErrorCode::InvalidRequest,
            format!("Days must be 1 to {HISTORY_DAYS}; got {window_days}."),
        ));
    }
    let clock = rt.ports.clock.as_ref();
    let started = clock.monotonic();
    let scanned = skill_studio_core::ops::scan_for_usage(rt, ctx);
    steps.push(step(clock, "installed_scan", started));
    steps.extend(steps_inside("installed_scan", ctx.take_steps()));
    let inventory = scanned?;
    let mut notes = inventory.unread_notes();
    let mut partial = inventory.completeness == Completeness::Partial;

    let now = rt.ports.clock.now();
    let started = clock.monotonic();
    let mut usage = SkillUsage::open(cache);
    steps.push(step(clock, "usage_cache_load", started));
    let started = clock.monotonic();
    let names = inventory
        .skills
        .iter()
        .map(|skill| &skill.name)
        .chain(inventory.lock_only.iter().map(|entry| &entry.name))
        .map(|name| name.0.clone())
        .collect();
    let window = usage.history_for_scope(
        &rt.scope,
        &inventory,
        window_days,
        now,
        &UsageFilter::default(),
        &names,
    );
    steps.push(step(clock, "history_refresh_and_tally", started));
    let started = clock.monotonic();
    let review_dates = match skill_studio_core::review::review_dates(rt, ctx) {
        Ok(dates) => dates,
        Err(error) => {
            partial = true;
            notes.push(format!("Review dates could not be read: {}", error.text()));
            BTreeMap::new()
        }
    };
    let mut review_due: BTreeMap<_, _> = review_dates
        .iter()
        .filter(|(_, date)| **date < now.date_naive())
        .map(|(name, &review_date)| {
            (
                name.clone(),
                DueReview {
                    review_date,
                    sessions: 0,
                },
            )
        })
        .collect();
    steps.push(step(clock, "review_dates", started));
    let started = clock.monotonic();
    let history_notes =
        crate::usage_report::history_notes(&window.history_status, &rt.ports.catalog);
    partial |= !history_notes.is_empty();
    notes.extend(history_notes);
    let mut triggers = BTreeMap::new();
    let uses: Vec<LibraryUses> = window
        .rows
        .into_iter()
        .map(|row| {
            if let Some(review) = review_due.get_mut(&row.skill) {
                review.sessions = row.sessions;
            }
            triggers.insert(row.skill.clone(), row.agent_triggers);
            LibraryUses {
                name: row.skill,
                uses: row.recent_uses,
                agents: row.agents,
            }
        })
        .collect();
    let library =
        skill_studio_core::library::agent_read_library(rt, ctx, &inventory, &uses, window_days);
    steps.push(step(clock, "skill_modes_and_lock_file", started));
    let library = library?;
    if library.report.partial {
        partial = true;
        notes.push("Some skill modes or the lock file could not be read.".to_owned());
    }
    let started = clock.monotonic();
    let mut links = Vec::new();
    let mut links_complete = false;
    if with_links {
        match skill_links_by_name(rt, ctx, &inventory) {
            Ok(report) => {
                links_complete = report.unreadable.is_empty();
                links = report.links;
                if !report.unreadable.is_empty() {
                    partial = true;
                    let named: Vec<_> = report.unreadable.iter().take(5).cloned().collect();
                    notes.push(format!(
                        "Dependency links could not be read in full for this many skills: {}, such as {}.",
                        report.unreadable.len(),
                        named.join(", ")
                    ));
                }
            }
            Err(error) => {
                partial = true;
                notes.push(format!(
                    "Links between skills could not be read: {}",
                    error.text()
                ));
            }
        }
    }
    // One gap blocks every suggestion on purpose. The unread text can name
    // any skill, so no skill is known to be free of that dependent.
    let park_evidence_complete = inventory.completeness != Completeness::Partial && links_complete;
    steps.push(step(clock, "skill_links", started));
    Ok(AgentReadData {
        inventory,
        library,
        agents_with_history: window.agents_with_history,
        history_status: window.history_status,
        triggers,
        links,
        review_due,
        observations: window.observations,
        review_dates,
        window_days,
        park_evidence_complete,
        partial,
        notes,
    })
}

/// The `overview` answer over the last 30 days. The default detail shows a
/// few places per candidate and counts the rest. Without `ask_github`, it
/// counts updates from the saved source checks only.
pub fn overview_answer(
    rt: &Runtime,
    ctx: &OpContext,
    detail: AnswerDetail,
    cache: Option<&Path>,
    ask_github: bool,
) -> Result<OverviewAnswer, CoreError> {
    let now = rt.ports.clock.now();
    let mut answer =
        overview_with_age(rt, ctx, cache, ask_github, &|copies| days_here(copies, now))?;
    if detail == AnswerDetail::Default {
        answer.shorten_candidates();
    }
    Ok(answer)
}

fn overview_with_age(
    rt: &Runtime,
    ctx: &OpContext,
    cache: Option<&Path>,
    ask_github: bool,
    age: &dyn Fn(&[skill_studio_core::dto::DeploymentDto]) -> Option<u32>,
) -> Result<OverviewAnswer, CoreError> {
    let mut data = gather_agent_read_data(rt, ctx, HISTORY_DAYS, true, cache)?;
    let (inventory, now) = (data.inventory.clone(), rt.ports.clock.now());
    let (updates, listing) = std::thread::scope(|scope| {
        let updates = scope.spawn(|| {
            owner_updates(rt, ctx, &inventory, cache, |skills| {
                ask_github
                    .then(|| crate::gh_currency::owner_updates_in(rt, ctx, skills))
                    .flatten()
            })
        });
        let listing = data.read_listing(rt, ctx);
        (updates.join(), listing)
    });
    let updates = updates.unwrap_or_else(|panic| std::panic::resume_unwind(panic))?;
    let mut answer = build_overview(
        rt,
        &data.inputs(rt),
        data.evidence(listing.as_ref(), age),
        data.partial,
        data.notes.clone(),
    );
    apply_source_updates(&mut answer, &inventory, updates, now);
    if let Some(report) = listing {
        answer.skill_lists = skill_studio_core::agent::skill_lists::skill_list_cuts(&report);
    }
    Ok(answer)
}

/// Replaces the local stale-copy count with Home's per-copy source check.
/// Without a check the count is 0 and `updates_from` says so. It does not add
/// a note: a read that already names why it is partial keeps that list exact.
fn apply_source_updates(
    answer: &mut OverviewAnswer,
    inventory: &Inventory,
    checked: Option<OwnerUpdates>,
    now: chrono::DateTime<chrono::Utc>,
) {
    let attention = &mut answer.needs_attention;
    let Some(checked) = checked else {
        attention.updates = 0;
        SOURCE_UPDATES_UNAVAILABLE.clone_into(&mut attention.updates_from);
        return;
    };
    let missed = checked.by_owner.values().any(|c| c.lookup_failed);
    attention.updates = source_update_count(&inventory.skills, &checked.by_owner);
    let rule = if missed {
        SOURCE_UPDATES_PARTIAL
    } else {
        SOURCE_UPDATES_NOTE
    };
    attention.updates_from = match checked.saved_at {
        Some(at) => format!("{rule} {}", saved_check_age(now - at)),
        None => rule.to_owned(),
    };
}

/// The `skills` answer. `unused` sets the window; else 30 days.
pub fn skills_answer(
    rt: &Runtime,
    ctx: &OpContext,
    request: &SkillsRequest,
    cache: Option<&Path>,
) -> Result<SkillsAnswer, CoreError> {
    if request.mismatches || request.conflicts.is_some() {
        if request.query.is_some()
            || request.agent.is_some()
            || request.mode.is_some()
            || request.unused.is_some()
            || request.source.is_some()
            || request.r#where.is_some()
            || request.count_by == Some(SkillsCountBy::Source)
            || request.status.is_some()
            || request.sort == Some(SkillsSort::Uses)
        {
            return Err(CoreError::new(
                ErrorCode::InvalidRequest,
                "Use mismatches or conflicts without list filters, counts by source or sorting by uses.",
            ));
        }
        if let Some(skills) = &request.conflicts {
            if request.mismatches || request.count_by.is_some() {
                return Err(CoreError::new(
                    ErrorCode::InvalidRequest,
                    "Use conflicts without mismatches or count_by.",
                ));
            }
            let report = skill_studio_core::ops::diagnose_conflict(
                rt,
                ctx,
                &skill_studio_core::dto::DiagnoseConflictRequest {
                    skills: skills.clone(),
                },
            )?;
            return Ok(conflicting_copies(&report, &rt.scope));
        }
        let report = skill_studio_core::ops_invocation::invocation(rt, ctx, &Default::default())?;
        return Ok(configured_mismatches(
            skill_studio_core::answers::invocation_mismatches(&report),
        ));
    }
    if matches!(
        request.count_by,
        Some(SkillsCountBy::Manual | SkillsCountBy::Auto)
    ) && request.status != Some(SkillStatus::ModeMismatch)
    {
        return Err(CoreError::new(
            ErrorCode::InvalidRequest,
            "Count by manual or auto with mismatches: true or status: mode_mismatch.",
        ));
    }
    let data = gather_agent_read_data(
        rt,
        ctx,
        request.unused.unwrap_or(HISTORY_DAYS),
        false,
        cache,
    )?;
    let mut answer = build_skills_list(&data.inputs(rt), request, data.partial, data.notes.clone());
    if request.status == Some(SkillStatus::ReviewDue) {
        answer.observations = data.observations;
        answer.partial |= !answer.observations.is_empty();
        for gap in &mut answer.observations {
            gap.path = rt.scope.display_path(&gap.path).into();
        }
    }
    Ok(answer)
}

/// The `skill` answer for a name, ref or full id, with the skill's last
/// changes from history. `rt` must open the real history to list them.
pub fn skill_answer(
    rt: &Runtime,
    ctx: &OpContext,
    input: &str,
    detail: AnswerDetail,
    cache: Option<&Path>,
) -> Result<SkillAnswer, CoreError> {
    let mut data = gather_agent_read_data(rt, ctx, HISTORY_DAYS, true, cache)?;
    one_skill(rt, ctx, input, detail, &mut data)
}

fn one_skill(
    rt: &Runtime,
    ctx: &OpContext,
    input: &str,
    detail: AnswerDetail,
    data: &mut AgentReadData,
) -> Result<SkillAnswer, CoreError> {
    let found = find_skill(&data.inputs(rt), input)?;
    let name = found.map_or_else(|| input.trim().to_owned(), |skill| skill.name.0.clone());
    let copies = found.into_iter().flat_map(|skill| &skill.deployments);
    let evals = skill_studio_core::skill_evals::latest(
        rt.ports.fs.as_ref(),
        &rt.scope.home.canonical,
        &name,
        copies.map(|copy| copy.path.as_path()),
    );
    let events = skill_studio_core::ops::list_events(
        rt,
        ctx,
        &ListEventsRequest {
            skill: Some(SkillName(name.clone())),
            limit: 3,
            check_drift: true,
            ..ListEventsRequest::default()
        },
    )
    .unwrap_or_else(|error| {
        data.partial = true;
        data.notes
            .push(format!("Past changes could not be read: {}", error.text()));
        Vec::new()
    });
    let evals = evals.unwrap_or_else(|error| {
        data.partial = true;
        data.notes
            .push(format!("Eval scores could not be read: {}", error.text()));
        Vec::new()
    });
    let records = SkillDetailRecords {
        evals: &evals,
        events: &events,
        review_date: data.review_dates.get(&name).copied(),
    };
    build_skill_detail(
        &data.inputs(rt),
        input,
        detail,
        records,
        data.partial,
        data.notes.clone(),
    )
}

/// `show`: the `skill` answer for a person, with the folder of every copy
/// and which commands accept the skill.
#[derive(Debug, Clone, Serialize, JsonSchema)]
pub struct ShownSkill {
    /// What the MCP tool `skill` answers.
    #[serde(flatten)]
    pub skill: SkillAnswer,
    /// Copies `park` accepts. It takes the skill's name when there is one,
    /// and an ID when there are more.
    pub park_copies: usize,
    /// `usage --compare` lists the skill: it has a copy that is not parked
    /// and not a plugin's.
    #[serde(skip)]
    pub compared: bool,
}

impl Outcome for ShownSkill {
    const LISTS: &'static [ViewList<'static>] = <SkillAnswer as AnswerPayload>::LISTS;

    fn status(&self) -> OpStatus {
        if self.skill.partial {
            OpStatus::Partial
        } else {
            OpStatus::Ok
        }
    }

    fn errors(&self) -> Vec<ErrorEntry> {
        let notes = self.skill.notes.iter();
        notes
            .map(|note| ErrorEntry::new(ErrorCode::Incomplete, note.as_str()))
            .collect()
    }
}

/// Everything about one skill, for the CLI.
pub fn show_skill(
    rt: &Runtime,
    ctx: &OpContext,
    name: &str,
    cache: Option<&Path>,
) -> Result<ShownSkill, CoreError> {
    rt.run(Operation::Show, ctx, || {
        let mut data = gather_agent_read_data(rt, ctx, HISTORY_DAYS, true, cache)?;
        let answer = one_skill(rt, ctx, name, AnswerDetail::Full, &mut data)?;
        let installed = data
            .inventory
            .skills
            .iter()
            .find(|s| s.name.0 == answer.name);
        let live = |copy: &DeploymentDto| {
            copy.plugin.is_none()
                && !matches!(copy.root.kind, RootKind::Parked | RootKind::PluginCache(_))
        };
        Ok(ShownSkill {
            park_copies: installed.map_or(0, |skill| skill.park_candidates(false).len()),
            compared: installed.is_some_and(|skill| skill.deployments.iter().any(live)),
            skill: answer,
        })
    })
}

/// The `usage` answer with `compare: true`: every live skill by agent, with
/// advice.
pub fn usage_compare_answer(
    rt: &Runtime,
    ctx: &OpContext,
    request: &UsageRequest,
    cache: Option<&Path>,
) -> Result<UsageAnswer, CoreError> {
    if request.since.is_some()
        || request.until.is_some()
        || request.project.is_some()
        || request.sessions
        || request.by != UsageBy::Skill
    {
        return Err(CoreError::new(
            ErrorCode::InvalidRequest,
            "compare takes days, agent, not_used_by and skill only.",
        ));
    }
    let clock = rt.ports.clock.as_ref();
    let started = clock.monotonic();
    let mut steps = Vec::new();
    let answer = compare_with_steps(rt, ctx, request, cache, &mut steps);
    ctx.record_timing(op_timing(clock, "skill_usage", started, steps));
    answer
}

fn compare_with_steps(
    rt: &Runtime,
    ctx: &OpContext,
    request: &UsageRequest,
    cache: Option<&Path>,
    steps: &mut Vec<StepTiming>,
) -> Result<UsageAnswer, CoreError> {
    let clock = rt.ports.clock.as_ref();
    let days = request.days.unwrap_or(HISTORY_DAYS);
    let gathered = gather_agent_read_data(rt, ctx, days, true, cache);
    steps.extend(ctx.take_steps());
    let mut data = gathered?;
    let started = clock.monotonic();
    let listing = data.read_listing(rt, ctx);
    steps.push(step(clock, "skill_listing", started));
    // The scan inside the listing files the same step names as
    // `installed_scan`, so only its total goes in.
    steps.extend(
        steps_inside("skill_listing", ctx.take_steps())
            .filter(|step| step.parent.as_deref() == Some("skill_listing")),
    );
    let started = clock.monotonic();
    if let Some(skill) = &request.skill {
        find_skill(&data.inputs(rt), skill)?;
    }
    let now = rt.ports.clock.now();
    let answer = build_usage_compare(
        &data.inputs(rt),
        data.evidence(listing.as_ref(), &|copies| days_here(copies, now)),
        request,
        UsageWindow {
            days: Some(days),
            since: (now - chrono::Duration::days(i64::from(days))).to_rfc3339(),
            until: None,
        },
        data.partial,
        data.notes.clone(),
    );
    steps.push(step(clock, "advice_build", started));
    Ok(answer)
}

/// Days since a skill's oldest live folder was created. An update that
/// replaces the folder makes it look newer, which only delays a Park
/// suggestion.
fn days_here(
    copies: &[skill_studio_core::dto::DeploymentDto],
    now: chrono::DateTime<chrono::Utc>,
) -> Option<u32> {
    copies
        .iter()
        .filter_map(|copy| std::fs::metadata(&copy.path).ok()?.created().ok())
        .map(chrono::DateTime::<chrono::Utc>::from)
        .min()
        .and_then(|at| u32::try_from((now - at).num_days()).ok())
}
