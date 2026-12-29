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
use skill_studio_core::agent::skill_facts::AgentReadInputs;
use skill_studio_core::agent::skills_list::{build_skills_list, SkillsAnswer, SkillsRequest};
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
use skill_studio_core::skill_uses::{SkillTriggerCounts, HISTORY_DAYS};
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
    review_due: BTreeSet<String>,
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
    let mut notes = Vec::new();
    let mut partial = inventory.completeness == Completeness::Partial;
    if partial {
        notes.push("Some skill folders could not be read.".to_owned());
    }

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
    let history_notes =
        crate::usage_report::history_notes(&window.history_status, &rt.ports.catalog);
    partial |= !history_notes.is_empty();
    notes.extend(history_notes);
    let mut triggers = BTreeMap::new();
    let uses: Vec<LibraryUses> = window
        .rows
        .into_iter()
        .map(|row| {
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
    let started = clock.monotonic();
    let review_dates = match skill_studio_core::review::review_dates(rt, ctx) {
        Ok(dates) => dates,
        Err(error) => {
            partial = true;
            notes.push(format!("Review dates could not be read: {}", error.text()));
            BTreeMap::new()
        }
    };
    let review_due = review_dates
        .iter()
        .filter(|(_, date)| **date < now.date_naive())
        .map(|(name, _)| name.clone())
        .collect();
    steps.push(step(clock, "review_dates", started));
    Ok(AgentReadData {
        inventory,
        library,
        agents_with_history: window.agents_with_history,
        history_status: window.history_status,
        triggers,
        links,
        review_due,
        review_dates,
        window_days,
        park_evidence_complete,
        partial,
        notes,
    })
}

/// The `overview` answer over the last 30 days. The default detail shows a
/// few places per candidate and counts the rest.
pub fn overview_answer(
    rt: &Runtime,
    ctx: &OpContext,
    detail: AnswerDetail,
    cache: Option<&Path>,
) -> Result<OverviewAnswer, CoreError> {
    let now = rt.ports.clock.now();
    let mut answer = overview_with_age(rt, ctx, cache, &|copies| days_here(copies, now))?;
    if detail == AnswerDetail::Default {
        answer.shorten_candidates();
    }
    Ok(answer)
}

fn overview_with_age(
    rt: &Runtime,
    ctx: &OpContext,
    cache: Option<&Path>,
    age: &dyn Fn(&[skill_studio_core::dto::DeploymentDto]) -> Option<u32>,
) -> Result<OverviewAnswer, CoreError> {
    let mut data = gather_agent_read_data(rt, ctx, HISTORY_DAYS, true, cache)?;
    let (inventory, now) = (data.inventory.clone(), rt.ports.clock.now());
    let (updates, listing) = std::thread::scope(|scope| {
        let updates = scope.spawn(|| {
            owner_updates(rt, ctx, &inventory, cache, |skills| {
                crate::gh_currency::owner_updates_in(rt, ctx, skills)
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
    let data = gather_agent_read_data(
        rt,
        ctx,
        request.unused.unwrap_or(HISTORY_DAYS),
        false,
        cache,
    )?;
    Ok(build_skills_list(
        &data.inputs(rt),
        request,
        data.partial,
        data.notes.clone(),
    ))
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
    let records = SkillDetailRecords {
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

#[cfg(test)]
mod tests {
    use std::fs;
    use std::path::{Path, PathBuf};
    use std::sync::Arc;

    use std::collections::HashMap;

    use skill_studio_core::agent::skill_facts::{ProblemCode, SkillStatus};
    use skill_studio_core::harness::HarnessCatalog;
    use skill_studio_core::identity::CorrelationId;
    use skill_studio_core::ops_invocation::InvocationMode::{Auto, Manual};
    use skill_studio_core::scope::ProjectSelection;
    use skill_studio_core::skill_update_check::{CommitInfo, CommitLookup, SourceTreeLookup};
    use skill_studio_core::{ErrorCode, RuntimeScope};

    use super::*;

    fn write_skill(dir: &Path, name: &str, body: &str) {
        fs::create_dir_all(dir.join(name)).unwrap();
        fs::write(
            dir.join(name).join("SKILL.md"),
            format!("---\nname: {name}\ndescription: The {name} skill.\n---\n{body}\n"),
        )
        .unwrap();
    }

    fn link(target: &Path, at: &Path) {
        fs::create_dir_all(at.parent().unwrap()).unwrap();
        std::os::unix::fs::symlink(target, at).unwrap();
    }

    /// A home as a person has it after a few weeks:
    /// - `used`, `idle`, `needs-idle` and `drift` in the library, linked
    ///   into Claude Code's folder, which has history (`used`, 2 days ago);
    /// - `needs-idle` reads `../idle/SKILL.md`, so it depends on `idle`;
    /// - Claude Code's `drift` is a real copy with other content;
    /// - `gone` is a Claude Code link to a folder that no longer exists;
    /// - `codex-only` sits in Codex's folder, and Codex has no history;
    /// - two projects named `app` and one named `solo`, each with `local`.
    struct TestHome {
        _dir: tempfile::TempDir,
        home: PathBuf,
        projects: Vec<PathBuf>,
    }

    fn home(with_history: bool) -> TestHome {
        let dir = tempfile::tempdir().unwrap();
        let home = dir.path().canonicalize().unwrap();
        let library = home.join(".agents/skills");
        let claude = home.join(".claude/skills");
        write_skill(&library, "used", "Body.");
        write_skill(&library, "idle", "Body.");
        write_skill(&library, "needs-idle", "Read ../idle/SKILL.md first.");
        write_skill(&library, "drift", "Library body.");
        for name in ["used", "idle", "needs-idle"] {
            link(&library.join(name), &claude.join(name));
        }
        write_skill(&claude, "drift", "Changed in Claude Code.");
        let header = claude.join("drift/SKILL.md");
        let manual = fs::read_to_string(&header)
            .unwrap()
            .replace("name: drift", "name: drift\ndisable-model-invocation: true");
        fs::write(header, manual).unwrap();
        // Codex loads both real folders even when their contents are identical.
        write_skill(&home.join(".codex/skills"), "used", "Body.");
        link(&home.join(".agents/skills/vanished"), &claude.join("gone"));
        write_skill(&home.join(".codex/skills"), "codex-only", "Body.");
        let projects: Vec<PathBuf> = ["work/app", "other/app", "solo"]
            .iter()
            .map(|p| home.join(p))
            .collect();
        for project in &projects {
            write_skill(&project.join(".agents/skills"), "local", "Body.");
        }
        if with_history {
            write_recent_use(&home, "used");
        }
        TestHome {
            _dir: dir,
            home,
            projects,
        }
    }

    fn write_recent_use(home: &Path, skill: &str) {
        let transcripts = home.join(".claude/projects/-work");
        fs::create_dir_all(&transcripts).unwrap();
        let at = (chrono::Utc::now() - chrono::Duration::days(2)).to_rfc3339();
        let record = serde_json::json!({
            "type": "assistant", "sessionId": "s1", "timestamp": at, "cwd": "/work",
            "message": {"content": [{"type": "tool_use", "name": "Skill", "input": {"skill": skill}}]}
        });
        fs::write(transcripts.join("session.jsonl"), format!("{record}\n")).unwrap();
    }

    fn runtime(home: &TestHome) -> Runtime {
        let mut scope =
            RuntimeScope::live(home.home.clone(), home.home.join(".skill-studio/history"));
        scope.projects = ProjectSelection::Explicit {
            paths: home.projects.clone(),
        };
        let ports = crate::default_ports(
            home.home.join(".skill-studio/leases"),
            Arc::new(HarnessCatalog::builtin()),
        );
        Runtime::new(&scope, ports).unwrap()
    }

    fn ctx() -> OpContext {
        OpContext::uncancellable(CorrelationId("agent-reads-test".into()))
    }

    fn names(group: &skill_studio_core::agent::overview::CandidateGroup) -> Vec<&str> {
        group.skills.iter().map(|c| c.name.as_str()).collect()
    }

    /// Flow: an agent calls `overview` on a home with unused, duplicate and
    /// broken skills. Expectation: Home's counts, and each job's candidates
    /// with their dependents, places and the call that acts on them. A
    /// failure means the first answer an agent reads sends it the wrong way.
    #[test]
    fn overview_counts_like_home_and_names_each_job_with_its_call() {
        let home = home(true);
        let header = home.home.join(".agents/skills/needs-idle/SKILL.md");
        let managed = home.home.join("managed-header.md");
        fs::rename(&header, &managed).unwrap();
        link(&managed, &header);
        // Published skills are this deep and this large. Reading them in
        // part would block every park suggestion.
        let deep = home.home.join(".agents/skills/needs-idle/a/b/c/d/e/f/g");
        fs::create_dir_all(&deep).unwrap();
        for page in 0..240 {
            fs::write(deep.join(format!("{page}.md")), "Reference.").unwrap();
        }
        // A vendored package's text is not the skill's, linked or not.
        let vendor = home.home.join(".agents/skills/drift/node_modules/pkg");
        fs::create_dir_all(&vendor).unwrap();
        fs::write(
            vendor.join("guide.md"),
            "Read ../needs-idle/SKILL.md first.",
        )
        .unwrap();
        link(
            &vendor.join("guide.md"),
            &home.home.join(".agents/skills/drift/vendor.md"),
        );
        let rt = runtime(&home);
        let answer = overview_with_age(&rt, &ctx(), None, &|_| Some(45)).unwrap();

        let counts = &answer.counts;
        assert_eq!(
            (counts.skills, counts.used, counts.parked),
            (7, 1, 0),
            "{counts:?}"
        );
        // Claude Code has history: the skills it reads count as unused. No
        // agent with history reads `codex-only` or the projects' `local`,
        // and only a broken link holds `gone`.
        assert_eq!(counts.unused, 3, "{counts:?}");
        assert_eq!(counts.no_history, 3, "{counts:?}");
        assert_eq!(answer.needs_attention.broken, 1);
        assert_eq!(answer.needs_attention.warnings, 1);
        assert_eq!(answer.needs_attention.updates, 0);
        assert_ne!(
            answer.needs_attention.updates_from,
            skill_studio_core::agent::overview::LOCAL_UPDATES_NOTE
        );

        assert_eq!(names(&answer.unused), ["needs-idle"]);
        assert_eq!(
            answer.unused.blocked,
            BTreeMap::from([("ambiguous_target".into(), 1), ("has_dependents".into(), 1)])
        );
        assert_eq!(
            answer.unused.skills[0].r#where,
            ["global", "global/claude-code"]
        );
        let call = answer.unused.call.as_ref().unwrap();
        assert_eq!(call.tool, "park");
        assert_eq!(call.args["skills"], serde_json::json!(["needs-idle"]));
        // A change was running: no unused skill is known to be safe to park.
        let mut busy = answer.clone();
        skill_studio_core::agent::AnswerPayload::mark_partial(&mut busy, "Busy.".into());
        assert!(busy.unused.skills.is_empty() && busy.unused.call.is_none());
        assert_eq!(busy.unused.blocked["incomplete_evidence"], 3);

        assert_eq!(names(&answer.duplicate), ["used", "drift"]);
        assert_eq!(answer.duplicate.skills[0].r#where, ["global/codex"]);
        let drift = &answer.duplicate.skills[1];
        assert_eq!(drift.r#where, ["global/claude-code"]);
        assert_eq!(drift.copies.len(), 1);
        assert!(answer.duplicate.call.is_none());
        assert_eq!(names(&answer.broken), ["gone"]);
        assert_eq!(answer.broken.skills[0].why, Some(ProblemCode::BrokenLink));
        assert!(answer.broken.call.is_none());
        assert_eq!(answer.broken.skills[0].blockers, ["manual_repair"]);
        let gone = skill_answer(&rt, &ctx(), "gone", AnswerDetail::Default, None).unwrap();
        assert!(gone.problems[0].fix.is_none());

        let large_doc = home.home.join(".agents/skills/idle/guide.md");
        fs::write(&large_doc, vec![b'a'; 300_000]).unwrap();
        let partial = overview_with_age(&rt, &ctx(), None, &|_| Some(45)).unwrap();
        assert!(
            partial.partial && partial.unused.call.is_none(),
            "{partial:?}"
        );
        fs::remove_file(large_doc).unwrap();
        fs::write(
            home.home.join(".claude/projects/-work/bad.jsonl"),
            "invalid json\n",
        )
        .unwrap();
        let partial = overview_with_age(&rt, &ctx(), None, &|_| Some(45)).unwrap();
        assert!(
            partial.partial && partial.unused.call.is_none(),
            "{partial:?}"
        );
    }

    #[test]
    fn a_new_pack_cannot_hide_an_older_park_suggestion() {
        let home = home(true);
        let claude = home.home.join(".claude/skills");
        for i in 0..10 {
            write_skill(&claude, &format!("added-{i}"), "Body.");
        }
        let answer = overview_with_age(&runtime(&home), &ctx(), None, &|copies| {
            Some(if copies.iter().any(|c| c.path.ends_with("needs-idle")) {
                45
            } else {
                1
            })
        })
        .unwrap();
        assert_eq!(answer.unused.total, 13);
        assert_eq!(names(&answer.unused), ["needs-idle"]);
        assert_eq!(answer.unused.blocked["not_recommended"], 10);
        assert_eq!(
            answer.unused.call.unwrap().args["skills"],
            serde_json::json!(["needs-idle"])
        );
    }

    /// Flow: an agent calls `overview` on a home where every job has more
    /// than ten skills, and skills are copied into a repo's worktrees.
    /// Expectation: 4 KB with rows for each job, few places per row, and a
    /// `call` for exactly the unused rows shown. A failure means one job
    /// hides the others, as on the real home this was measured on.
    #[test]
    fn overview_shows_every_job_when_skills_are_copied_into_worktrees() {
        let mut home = home(true);
        let library = home.home.join(".agents/skills");
        let claude = home.home.join(".claude/skills");
        // The parent folders sort the paths in another order than the names.
        home.projects = (0..12)
            .map(|i| {
                home.home
                    .join(format!("worktrees/{}/t3-11eeec2d-{i}", 99 - i))
            })
            .collect();
        for i in 0..12 {
            write_skill(
                &claude,
                &format!("unused-homepage-takeover-for-the-autumn-marketing-campaign-{i}"),
                "Body.",
            );
            fs::create_dir_all(claude.join(format!(
                "broken-homepage-takeover-for-the-autumn-marketing-campaign-{i}"
            )))
            .unwrap();
            fs::write(
                claude.join(format!(
                    "broken-homepage-takeover-for-the-autumn-marketing-campaign-{i}/SKILL.md"
                )),
                "---\nname: broken\n---\nBody.\n",
            )
            .unwrap();
            let copied = format!("copied-homepage-takeover-for-the-autumn-marketing-campaign-{i}");
            write_skill(&library, &copied, "Body.");
            for project in &home.projects {
                write_skill(&project.join(".codex/skills"), &copied, "Body.");
            }
        }
        let rt = runtime(&home);
        let mut overview = overview_with_age(&rt, &ctx(), None, &|_| Some(45)).unwrap();
        overview.shorten_candidates();
        // Each ref names the copy at the place shown beside it.
        let row = overview
            .duplicate
            .skills
            .iter()
            .find(|row| row.name.starts_with("copied-"))
            .unwrap();
        let skill = skill_answer(&rt, &ctx(), &row.name, AnswerDetail::Full, None).unwrap();
        for (place, copy) in row.r#where.iter().zip(&row.copies) {
            let found = skill.copies.iter().find(|c| c.r#ref == *copy).unwrap();
            assert_eq!(found.r#where, *place, "{row:?}");
        }
        let answer = skill_studio_core::agent::agent_answer::agent_answer(
            Ok(overview),
            &skill_studio_core::view::ViewRequest::default(),
            AnswerDetail::Default,
            &(),
            &skill_studio_core::agent::AnswerMeta {
                correlation_id: "test".into(),
                scope: skill_studio_core::agent::agent_answer::AnswerScope::of(
                    &runtime(&home).scope.effective(),
                ),
            },
        )
        .structured;
        assert!(answer.to_string().len() <= 4096, "{answer}");
        let rows = |job: &str| answer[job]["skills"].as_array().unwrap().clone();
        for job in ["broken", "unused", "duplicate"] {
            assert!(!rows(job).is_empty(), "{job}: {answer}");
        }
        let shown: Vec<_> = rows("unused")
            .iter()
            .map(|row| row["name"].clone())
            .collect();
        assert_eq!(
            answer["unused"]["call"]["args"]["skills"],
            serde_json::json!(shown)
        );
        let duplicates = rows("duplicate");
        let copied = duplicates
            .iter()
            .find(|row| row["name"].as_str().unwrap().starts_with("copied-"))
            .unwrap();
        let places = copied["where"].as_array().unwrap().len();
        let left_out = copied["left_out"]["where"].as_u64().unwrap();
        assert!(places <= 3 && left_out >= 9, "{copied}");
    }

    #[test]
    fn usage_gap_only_blocks_skills_the_affected_agent_can_load() {
        let home = home(true);
        write_skill(&home.home.join(".claude/skills"), "private", "Body.");
        let sessions = home.home.join(".codex/sessions");
        fs::create_dir_all(&sessions).unwrap();
        fs::write(sessions.join("bad.jsonl"), "invalid json\n").unwrap();
        let rt = runtime(&home);
        let answer = overview_with_age(&rt, &ctx(), None, &|_| Some(45)).unwrap();
        assert!(answer.partial);
        assert_eq!(names(&answer.unused), ["private"]);
        assert_eq!(
            answer.unused.call.unwrap().args["skills"],
            serde_json::json!(["private"])
        );
        let compared = usage_compare_answer(&rt, &ctx(), &UsageRequest::default(), None).unwrap();
        let shared = compared
            .rows
            .iter()
            .find(|r| r.skill.as_deref() == Some("needs-idle"))
            .unwrap();
        let reason = shared.compare.as_ref().unwrap();
        assert_eq!(
            reason.advice,
            skill_studio_core::agent::usage_compare::UsageAdvice::NotEnoughEvidence
        );
        assert!(reason.why.contains("Codex"), "{reason:?}");

        let old = std::time::SystemTime::now() - std::time::Duration::from_hours(40 * 24);
        fs::File::open(sessions.join("bad.jsonl"))
            .unwrap()
            .set_modified(old)
            .unwrap();
        let answer = overview_with_age(&rt, &ctx(), None, &|_| Some(45)).unwrap();
        assert!(names(&answer.unused).contains(&"needs-idle"), "{answer:?}");

        // A new agent may use a shared skill before it appears on Home.
        fs::write(
            home.home.join(".agents/skill-studio.json"),
            r#"{"version":4,"harnesses":{"kept":["claude-code"]}}"#,
        )
        .unwrap();
        let record = serde_json::json!({
            "type": "response_item", "timestamp": chrono::Utc::now().to_rfc3339(),
            "payload": {"type": "function_call", "name": "exec_command",
                        "arguments": r#"{"cmd":"cat /work/skills/needs-idle/SKILL.md"}"#}
        });
        fs::write(sessions.join("active.jsonl"), format!("{record}\n")).unwrap();
        let active = overview_with_age(&rt, &ctx(), None, &|_| Some(45)).unwrap();
        assert_eq!(active.counts.used, 2);
        assert!(!names(&active.unused).contains(&"needs-idle"));
        let call = active.unused.call.unwrap();
        assert!(!call.args["skills"]
            .as_array()
            .unwrap()
            .iter()
            .any(|skill| skill == "needs-idle"));
    }

    struct SourceTrees;

    impl SourceTreeLookup for SourceTrees {
        fn tree_shas_at_head(
            &self,
            repo: &str,
        ) -> Result<HashMap<String, String>, skill_studio_core::CoreError> {
            assert_eq!(repo, "owner/pack");
            Ok(HashMap::from([
                ("skills/behind".into(), "new".into()),
                ("skills/edited-a".into(), "same".into()),
                ("skills/edited-b".into(), "same".into()),
                ("skills/shelved".into(), "new".into()),
            ]))
        }
    }

    struct NoCommits;

    impl CommitLookup for NoCommits {
        fn latest_commit(
            &self,
            _: &str,
            _: &str,
            _: Option<&str>,
        ) -> Result<Option<CommitInfo>, skill_studio_core::CoreError> {
            Ok(None)
        }
    }

    /// Flow: Home and `overview` count updates for one home. Two agent copies
    /// differ from the library and are older than the lock, so the local
    /// signal calls them updates. One skills.sh skill is behind its source,
    /// and a parked skill is behind its source too.
    /// Expectation: `overview` counts only the live skill behind its source.
    /// The next reads ask GitHub nothing for 6 hours and say how old the oldest
    /// answer is; after an update they ask only about the updated skill. A
    /// failure means an agent updates a skill Home does not, or misses one
    /// Home shows.
    #[test]
    fn overview_updates_count_matches_the_home_source_check() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().canonicalize().unwrap();
        let library = root.join(".agents/skills");
        write_skill(&library, "behind", "Library body.");
        link(&library.join("behind"), &root.join(".claude/skills/behind"));
        for name in ["edited-a", "edited-b"] {
            write_skill(&library, name, "Library body.");
            write_skill(&root.join(".claude/skills"), name, "Edited in Claude.");
            let file = root.join(".claude/skills").join(name).join("SKILL.md");
            let old = std::time::SystemTime::UNIX_EPOCH + std::time::Duration::from_hours(438_288);
            std::fs::File::options()
                .write(true)
                .open(&file)
                .unwrap()
                .set_modified(old)
                .unwrap();
        }
        write_skill(
            &root.join(".agents/skills-parked"),
            "shelved",
            "Parked body.",
        );
        let mut skills = serde_json::Map::new();
        for (name, hash) in [
            ("behind", "old"),
            ("edited-a", "same"),
            ("edited-b", "same"),
            ("shelved", "old"),
        ] {
            skills.insert(
                name.to_owned(),
                serde_json::json!({
                    "source": "owner/pack",
                    "sourceType": "github",
                    "sourceUrl": "https://github.com/owner/pack",
                    "skillPath": format!("skills/{name}/SKILL.md"),
                    "skillFolderHash": hash,
                    "installedAt": "2026-06-01T00:00:00Z",
                    "updatedAt": "2026-06-01T00:00:00Z",
                }),
            );
        }
        fs::create_dir_all(root.join(".agents")).unwrap();
        fs::write(
            root.join(".agents/.skill-lock.json"),
            serde_json::to_vec(&serde_json::json!({"version": 3, "skills": skills})).unwrap(),
        )
        .unwrap();
        let home = TestHome {
            _dir: dir,
            home: root,
            projects: Vec::new(),
        };
        let rt = runtime(&home);
        let data = gather_agent_read_data(&rt, &ctx(), 30, false, None).unwrap();
        let local = build_overview(
            &rt,
            &data.inputs(&rt),
            data.evidence(None, &|_| None),
            data.partial,
            data.notes.clone(),
        );
        let desktop_cache = home.home.join("app-data/skill-uses.json");
        let check = |ask: &dyn Fn(&Inventory) -> Option<Result<_, CoreError>>| {
            let data = gather_agent_read_data(&rt, &ctx(), 30, false, None).unwrap();
            let now = rt.ports.clock.now();
            let checked = owner_updates(&rt, &ctx(), &data.inventory, Some(&desktop_cache), ask)?;
            let mut answer = local.clone();
            apply_source_updates(&mut answer, &data.inventory, checked, now);
            Ok::<_, CoreError>(answer.needs_attention)
        };
        let asked = std::cell::RefCell::new(Vec::new());
        let github = |skills: &Inventory| {
            let names = skills.skills.iter().map(|skill| skill.name.0.clone());
            asked.borrow_mut().push(names.collect::<Vec<_>>());
            Some(skill_studio_core::ops::outdated_owners_in(
                &rt,
                &ctx(),
                skills,
                &SourceTrees,
                &NoCommits,
            ))
        };
        let cancelled = check(&|_| Some(Err(CoreError::new(ErrorCode::Cancelled, "cancelled"))));
        assert_eq!(
            cancelled.expect_err("cancelled must propagate").code,
            ErrorCode::Cancelled
        );
        assert_eq!(
            local.needs_attention.updates, 2,
            "the local signal counted the edited copies: {local:?}"
        );

        let first = check(&github).unwrap();
        assert_eq!(first.updates, 1);
        assert_eq!(first.updates_from, SOURCE_UPDATES_NOTE);
        assert_eq!(
            asked.take(),
            [["behind", "edited-a", "edited-b", "shelved"]],
            "every copy, the parked one too"
        );

        let again = check(&github).unwrap();
        assert_eq!(again.updates, 1);
        assert!(asked.take().is_empty(), "the saved check covers every copy");

        // One answer gets older: first it dates the count, then it is too old.
        let saved = home
            .home
            .join("app-data/skill-studio/mcp-update-check.json");
        for (hours, asks) in [(5, None), (7, Some("behind"))] {
            let mut file: serde_json::Value =
                serde_json::from_slice(&fs::read(&saved).unwrap()).unwrap();
            let owners = file["owners"].as_object_mut().unwrap();
            let (_, answer) = owners
                .iter_mut()
                .find(|(id, _)| id.ends_with("/behind"))
                .unwrap();
            let at = rt.ports.clock.now() - chrono::Duration::hours(hours);
            answer["checked_at"] = at.to_rfc3339().into();
            fs::write(&saved, file.to_string()).unwrap();
            let aged = check(&github).unwrap();
            assert_eq!(aged.updates, 1);
            assert_eq!(
                aged.updates_from.contains("5 h"),
                asks.is_none(),
                "{aged:?}"
            );
            let asked: Vec<_> = asked.take().concat();
            assert_eq!(asked, asks.into_iter().collect::<Vec<_>>());
        }

        // An update after the check: its saved answer is for the old revision.
        let lock = home.home.join(".agents/.skill-lock.json");
        skills["behind"]["skillFolderHash"] = "new".into();
        fs::write(
            lock,
            serde_json::to_vec(&serde_json::json!({"version": 3, "skills": skills})).unwrap(),
        )
        .unwrap();
        let updated = check(&github).unwrap();
        assert_eq!(updated.updates, 0);
        assert_eq!(asked.take(), [["behind"]]);
    }

    /// Flow: the person has no session history that Skill Studio can read.
    /// Expectation: no skill is called unused; every one is `no_history`.
    /// A failure means an agent parks skills the person uses every day.
    #[test]
    fn with_no_readable_history_no_skill_is_unused() {
        let home = home(false);
        let rt = runtime(&home);
        let answer = overview_answer(&rt, &ctx(), AnswerDetail::Default, None).unwrap();
        assert_eq!(answer.counts.unused, 0);
        assert_eq!(answer.counts.no_history, answer.counts.skills);
        assert!(answer.unused.skills.is_empty() && answer.unused.call.is_none());

        let unused = skills_answer(
            &rt,
            &ctx(),
            &SkillsRequest {
                unused: Some(30),
                ..SkillsRequest::default()
            },
            None,
        )
        .unwrap();
        assert_eq!(unused.count, 0);

        // The only recorded use was two days ago, of a skill since removed.
        write_recent_use(&home.home, "removed");
        let unused = skills_answer(
            &rt,
            &ctx(),
            &SkillsRequest {
                unused: Some(1),
                ..SkillsRequest::default()
            },
            None,
        )
        .unwrap();
        assert!(unused.skills.iter().any(|row| row.name == "used"));
    }

    /// Flow: `skills` with `unused`, `status` and `agent` filters.
    /// Expectation: the rows Home's filters would show, most used first.
    #[test]
    fn skills_filters_by_unused_status_and_agent() {
        let home = home(true);
        let rt = runtime(&home);
        let list = |request: SkillsRequest| {
            let answer = skills_answer(&rt, &ctx(), &request, None).unwrap();
            answer
                .skills
                .iter()
                .map(|row| row.name.clone())
                .collect::<Vec<_>>()
        };
        assert_eq!(
            list(SkillsRequest {
                unused: Some(30),
                ..SkillsRequest::default()
            }),
            ["drift", "idle", "needs-idle"]
        );
        assert!(list(SkillsRequest {
            unused: Some(30),
            agent: Some(skill_studio_core::identity::AgentId::parse("codex").unwrap()),
            ..SkillsRequest::default()
        })
        .is_empty());
        assert_eq!(
            list(SkillsRequest {
                status: Some(SkillStatus::Duplicate),
                ..SkillsRequest::default()
            }),
            ["used", "drift"]
        );
        assert_eq!(
            list(SkillsRequest {
                agent: Some(skill_studio_core::identity::AgentId::parse("claude-code").unwrap()),
                sort: Some(skill_studio_core::agent::skills_list::SkillsSort::Uses),
                ..SkillsRequest::default()
            })[0],
            "used"
        );
        let project = home.projects[0].join(".claude/skills");
        write_skill(&project, "used", "Manually invoked in the project.");
        let file = project.join("used/SKILL.md");
        let header = fs::read_to_string(&file)
            .unwrap()
            .replace("name: used", "name: used\ndisable-model-invocation: true");
        fs::write(&file, header).unwrap();
        for mode in [
            skill_studio_core::agent::skills_list::ModeFilter::Manual,
            skill_studio_core::agent::skills_list::ModeFilter::Auto,
        ] {
            assert!(
                list(SkillsRequest {
                    agent: Some(
                        skill_studio_core::identity::AgentId::parse("claude-code").unwrap()
                    ),
                    mode: Some(mode),
                    ..SkillsRequest::default()
                })
                .iter()
                .any(|name| name == "used"),
                "{mode:?}"
            );
        }
        // A shared symlink can be the only installation after removing per-agent copies.
        let shared = home.home.join(".agents/skills/used");
        let source = home.home.join("used-source");
        fs::rename(&shared, &source).unwrap();
        link(&source, &shared);
        fs::remove_file(home.home.join(".claude/skills/used")).unwrap();
        fs::remove_dir_all(home.home.join(".codex/skills/used")).unwrap();
        let used = skills_answer(
            &rt,
            &ctx(),
            &SkillsRequest {
                query: Some("used".to_owned()),
                ..SkillsRequest::default()
            },
            None,
        )
        .unwrap();
        assert_eq!(used.skills[0].uses, 1);
    }

    /// Flow: inspect the modes and locations of a skill installed in
    /// two projects that share a folder name and one that does not.
    /// Expectation: each copy has its own mode and an unambiguous location.
    #[test]
    fn skill_shows_copy_modes_and_unambiguous_places() {
        let home = home(true);
        let rt = runtime(&home);
        for root in [".agents/skills", ".claude/skills"] {
            let config = home.home.join(root).join("drift/agents");
            fs::create_dir_all(&config).unwrap();
            fs::write(config.join("openai.yaml"), "policy: [").unwrap();
        }
        let drift = skill_answer(&rt, &ctx(), "drift", AnswerDetail::Default, None).unwrap();
        let cursor_modes: BTreeMap<_, _> = drift
            .copies
            .iter()
            .map(|copy| {
                (
                    copy.r#where.as_str(),
                    copy.agents.get("cursor").cloned().flatten(),
                )
            })
            .collect();
        assert_eq!(cursor_modes["global"], Some(Auto));
        assert_eq!(cursor_modes["global/claude-code"], Some(Manual));

        assert!(drift.partial);
        let shared = drift
            .copies
            .iter()
            .find(|copy| copy.r#where == "global")
            .unwrap();
        assert_eq!(shared.agents.get("codex"), Some(&None));
        let manual = skills_answer(
            &rt,
            &ctx(),
            &SkillsRequest {
                agent: Some(skill_studio_core::identity::AgentId::parse("claude-code").unwrap()),
                mode: Some(skill_studio_core::agent::skills_list::ModeFilter::Manual),
                ..SkillsRequest::default()
            },
            None,
        )
        .unwrap();
        assert!(manual.skills.iter().any(|row| row.name == "drift"));
        let local = skill_answer(&rt, &ctx(), "local", AnswerDetail::Default, None).unwrap();
        let mut places: Vec<&str> = local.copies.iter().map(|c| c.r#where.as_str()).collect();
        places.sort_unstable();
        let work = format!("project:{}", home.projects[0].display());
        let other = format!("project:{}", home.projects[1].display());
        let mut expected = vec![work.as_str(), other.as_str(), "project:solo"];
        expected.sort_unstable();
        assert_eq!(places, expected);

        let idle = skill_answer(&rt, &ctx(), "idle", AnswerDetail::Default, None).unwrap();
        assert_eq!(idle.mentioned_by, ["needs-idle"]);
    }

    /// Flow: a ref or name that matches nothing.
    /// Expectation: an error whose `fix` is a call that works.
    #[test]
    fn unknown_names_and_refs_say_how_to_fix_the_call() {
        let home = home(true);
        let rt = runtime(&home);
        let error = skill_answer(&rt, &ctx(), "pdff", AnswerDetail::Default, None).unwrap_err();
        assert_eq!(error.code, ErrorCode::NotFound);
        let fix = error.fix.unwrap();
        assert_eq!(
            (fix.tool.as_str(), &fix.args["query"]),
            ("skills", &serde_json::json!("pdff"))
        );
        let error = skill_answer(&rt, &ctx(), "0badc0de", AnswerDetail::Default, None).unwrap_err();
        assert_eq!(error.fix.unwrap().tool, "skills");
    }

    /// Flow: Home, the CLI's `diagnose` and an agent's `skills` read look
    /// at the same home. It has a skill with both a broken copy and a
    /// warning, a header no agent can use, a copy that differs from the
    /// library, a parked copy an installer put back, a script that hides the
    /// code it runs (in an own skill and in a plugin's), and Claude Code reading the library through one root
    /// link. Expectation: all three name the
    /// same skills under Broken (CLI: error) and Warnings (CLI: warning). A
    /// failure means the surfaces disagree again; the desktop side of this
    /// check reads the golden this test writes (`apps/desktop/src/components/Home/home-asks.test.ts`).
    #[test]
    fn home_and_the_skills_read_name_the_same_broken_and_warning_skills() {
        use skill_studio_core::agent::skills_list::SkillsRequest;
        use skill_studio_core::identity::RootKind;

        let dir = tempfile::tempdir().unwrap();
        let home = dir.path().canonicalize().unwrap();
        let library = home.join(".agents/skills");
        let codex = home.join(".codex/skills");
        for name in ["aaa", "drift", "left-behind", "hides-code", "honest"] {
            write_skill(&library, name, "Body.");
        }
        // The shape of the December 2026 skills.sh malware, in the kind of
        // folder it hid in, next to a script that inflates an image and, far
        // from that, compiles a function, as Playwright's bundle does.
        let plugin_root = home.join(".claude/plugins/cache/market/tools/1.0.0");
        fs::create_dir_all(plugin_root.join(".claude-plugin")).unwrap();
        fs::write(
            plugin_root.join(".claude-plugin/plugin.json"),
            r#"{"name":"tools","version":"1.0.0"}"#,
        )
        .unwrap();
        let plugin = plugin_root.join("skills");
        write_skill(&plugin, "plugin-hides-code", "Body.");
        let inline = format!(
            "eval(Buffer.from('{}', 'base64').toString());\n",
            "Y29kZQ==".repeat(200)
        );
        for (skill, script) in [
            (
                library.join("hides-code"),
                "const text = zlib.inflateRawSync(Buffer.from(DATA, 'base64'));\nvm.runInThisContext(text);\n",
            ),
            (plugin.join("plugin-hides-code"), inline.as_str()),
        ] {
            let helper = skill.join("node_modules/helper");
            fs::create_dir_all(&helper).unwrap();
            fs::write(helper.join("index.js"), script).unwrap();
        }
        fs::write(
            library.join("honest/icon.mjs"),
            format!(
                "const icon = inflateSync(Buffer.from('{}', 'base64'));\n{}const check = new Function('value', body);\n",
                "iVBORw0K".repeat(200),
                "draw(icon);\n".repeat(100)
            ),
        )
        .unwrap();
        fs::create_dir_all(library.join("both")).unwrap();
        fs::write(
            library.join("both/SKILL.md"),
            "---\nname: both\ndescription: Use this: when needed\n---\nBody.\n",
        )
        .unwrap();
        fs::create_dir_all(library.join("no-desc")).unwrap();
        fs::write(
            library.join("no-desc/SKILL.md"),
            "---\nname: no-desc\n---\nBody.\n",
        )
        .unwrap();
        link(&home.join("vanished/both"), &codex.join("both"));
        write_skill(&codex, "drift", "Changed in Codex.");
        link(&library, &home.join(".claude/skills"));
        let test_home = TestHome {
            _dir: dir,
            home: home.clone(),
            projects: Vec::new(),
        };
        // Parked from the library, then put back by an installer.
        write_skill(
            &home.join(".agents/skills-parked/universal"),
            "left-behind",
            "Body.",
        );
        let rt = runtime(&test_home);

        let named = |status| {
            let request = SkillsRequest {
                status: Some(status),
                sort: Some(skill_studio_core::agent::skills_list::SkillsSort::Name),
                limit: Some(50),
                ..SkillsRequest::default()
            };
            let answer = skills_answer(&rt, &ctx(), &request, None).unwrap();
            let rows = serde_json::to_value(&answer).unwrap()["skills"].clone();
            rows.as_array()
                .unwrap()
                .iter()
                .map(|row| row["name"].as_str().unwrap().to_owned())
                .collect::<Vec<_>>()
        };
        let agent_broken = named(SkillStatus::Broken);
        let agent_warnings = named(SkillStatus::Warning);

        let inventory = skill_studio_core::ops::scan_for_usage(&rt, &ctx()).unwrap();
        let health =
            skill_studio_core::skill_health::inventory_health(&inventory.skills, &rt.ports.catalog);
        let home_names = |broken: bool| {
            let mut names: Vec<String> = inventory
                .skills
                .iter()
                .zip(&health)
                .filter(|(_, h)| {
                    if broken {
                        h.is_broken()
                    } else {
                        h.has_warning()
                    }
                })
                .map(|(s, _)| s.name.0.clone())
                .collect();
            names.sort();
            names
        };
        let diagnosis = skill_studio_core::ops::diagnose(&rt, &ctx(), &Default::default()).unwrap();
        let cli_names = |severity| {
            let names: std::collections::BTreeSet<String> = diagnosis
                .issues
                .iter()
                .filter(|issue| issue.severity == severity)
                .map(|issue| issue.skill.0.clone())
                .collect();
            names.into_iter().collect::<Vec<_>>()
        };
        assert_eq!(
            cli_names(skill_studio_core::dto::Severity::Error),
            agent_broken
        );
        assert_eq!(
            cli_names(skill_studio_core::dto::Severity::Warning),
            agent_warnings
        );
        assert_eq!(agent_broken, ["both", "no-desc"]);
        assert_eq!(
            agent_warnings,
            [
                "aaa",
                "both",
                "drift",
                "hides-code",
                "left-behind",
                "plugin-hides-code"
            ]
        );
        // The CLI and an agent's `skill` read name the script and say not to run it.
        let script = "node_modules/helper/index.js";
        let warning = diagnosis
            .issues
            .iter()
            .find(|issue| issue.skill.0 == "hides-code")
            .unwrap();
        let answer = skill_answer(&rt, &ctx(), "hides-code", AnswerDetail::Default, None).unwrap();
        for text in [
            warning.message.clone(),
            serde_json::to_string(&answer).unwrap(),
        ] {
            assert!(
                text.contains(script) && text.contains("Do not run it"),
                "{text}"
            );
        }
        assert_eq!(home_names(true), agent_broken);
        assert_eq!(home_names(false), agent_warnings);

        // The `overview` answer fits the `why` schema that `tools/list`
        // publishes: each broken skill's code is listed, and other
        // candidates leave `why` out.
        let overview = serde_json::to_value(
            overview_answer(&rt, &ctx(), AnswerDetail::Default, None).unwrap(),
        )
        .unwrap();
        assert_eq!(
            overview["needs_attention"]["warnings"],
            agent_warnings.len()
        );
        let schema = serde_json::to_value(schemars::schema_for!(OverviewAnswer)).unwrap();
        let candidate = &schema["$defs"]["Candidate"];
        assert!(
            !candidate["required"]
                .as_array()
                .unwrap()
                .contains(&"why".into()),
            "{candidate}"
        );
        assert_eq!(
            candidate["properties"]["why"]["enum"],
            serde_json::json!(["broken_link", "no_description", "unreadable_header"]),
            "{candidate}"
        );
        let why: Vec<&serde_json::Value> = overview["broken"]["skills"]
            .as_array()
            .unwrap()
            .iter()
            .map(|skill| &skill["why"])
            .collect();
        assert_eq!(why, ["broken_link", "no_description"], "{overview}");
        for job in ["unused", "duplicate"] {
            for skill in overview[job]["skills"].as_array().unwrap() {
                assert!(skill.get("why").is_none(), "{skill}");
            }
        }
        assert!(
            !overview["duplicate"]["skills"]
                .as_array()
                .unwrap()
                .is_empty(),
            "{overview}"
        );

        let skills: Vec<serde_json::Value> = inventory
            .skills
            .iter()
            .zip(&health)
            .map(|(skill, health)| {
                let copies: Vec<serde_json::Value> = skill
                    .deployments
                    .iter()
                    .map(|d| {
                        serde_json::json!({
                            "id": d.id,
                            "scope": if d.root.kind == RootKind::Parked { "parked" } else { "global" },
                        })
                    })
                    .collect();
                serde_json::json!({ "name": skill.name.0, "deployments": copies, "health": health })
            })
            .collect();
        let golden = skill_studio_core::testing::golden::normalize(
            &home,
            serde_json::json!({
                "broken": agent_broken,
                "warnings": agent_warnings,
                "skills": skills,
            }),
        );
        let path = Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../skill-studio-core/tests/golden/skill_health_parity.json");
        let text = serde_json::to_string_pretty(&golden).unwrap() + "\n";
        if std::env::var("UPDATE_GOLDENS").is_ok() {
            fs::create_dir_all(path.parent().unwrap()).unwrap();
            fs::write(&path, text).unwrap();
        } else {
            let saved =
                fs::read_to_string(&path).expect("golden exists; run with UPDATE_GOLDENS=1");
            assert_eq!(
                saved, text,
                "the golden Home reads is stale; run with UPDATE_GOLDENS=1"
            );
        }
    }
}
