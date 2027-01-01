//! The schema 2 reads over Skill Studio's existing reports: `skill_lists`
//! (the listing estimate), `extras`, `usage` (the use index and, on
//! request, recent sessions), `history` (the event store and interrupted
//! changes), `packs` (local packs) and `check_updates` (each source).
//! Gathered here, shaped by the builders in `skill_studio_core::agent`, so
//! the MCP server and the CLI give the same answer.

use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;

use chrono::{DateTime, Utc};
use skill_studio_core::agent::check_updates::{
    add_pack_updates, build_check_updates, build_skill_versions, CheckUpdatesAnswer,
    CheckUpdatesRequest,
};
use skill_studio_core::agent::extras_list::{build_extras, ExtrasAnswer, ExtrasListRequest};
use skill_studio_core::agent::history::{
    build_history, HistoryAnswer, HistoryChange, HistoryRequest, InterruptedChange,
    HISTORY_DEFAULT_DAYS, HISTORY_PAGE_ROWS,
};
use skill_studio_core::agent::packs::{build_packs, PacksAnswer, PacksRequest};
use skill_studio_core::agent::skill_lists::{
    build_skill_lists, SkillListsAnswer, SkillListsRequest,
};
use skill_studio_core::agent::usage::{
    build_usage, UsageActions, UsageAnswer, UsageBy, UsageRequest, UsageSession, UsageTally,
    UsageWindow,
};
use skill_studio_core::agent::{AnswerDetail, AnswerPayload, ProjectNames};
use skill_studio_core::dto::{Completeness, ListEventsRequest, ScanRequest};
use skill_studio_core::identity::{EventId, SkillName};
use skill_studio_core::listing_visibility::ListingRequest;
use skill_studio_core::pack::{PackListRequest, PackReport, PackShowRequest};
use skill_studio_core::ports::{CancelToken, OpContext, Runtime};
use skill_studio_core::{CoreError, ErrorCode};

use crate::usage_report::{parse_usage_time, SkillUsage, UsageFilter, DEFAULT_USAGE_DAYS};

/// Project names for the scope's projects and `more` paths.
fn project_names<'a>(rt: &Runtime, more: impl IntoIterator<Item = &'a Path>) -> ProjectNames {
    let mut paths: Vec<PathBuf> = rt
        .scope
        .projects
        .iter()
        .map(|p| p.lexical.clone())
        .collect();
    paths.extend(more.into_iter().map(Path::to_path_buf));
    ProjectNames::for_paths(&paths)
}

/// The note a read gives when its scan could not read everything, so a skill
/// missing from the answer may still be installed.
const SKILL_FOLDERS_UNREAD: &str =
    "Some skill folders or settings files could not be read, so this answer may miss skills. `skill-studio diagnose` names them.";

fn invalid(message: impl Into<String>) -> CoreError {
    CoreError::new(ErrorCode::InvalidRequest, message.into())
}

fn parse_time(field: &str, text: Option<&str>) -> Result<Option<DateTime<Utc>>, CoreError> {
    text.map(|text| parse_usage_time(text).map_err(|e| invalid(format!("{field}: {e}"))))
        .transpose()
}

/// The `skill_lists` answer: each agent's home skill list.
pub fn skill_lists_answer(
    rt: &Runtime,
    ctx: &OpContext,
    request: &SkillListsRequest,
) -> Result<SkillListsAnswer, CoreError> {
    let report =
        skill_studio_core::listing_visibility::listing(rt, ctx, &ListingRequest::default())?;
    let mut answer = build_skill_lists(&report, request, false, Vec::new());
    if report.completeness == Completeness::Partial {
        answer.mark_partial(SKILL_FOLDERS_UNREAD.to_owned());
    }
    Ok(answer)
}

/// The `extras` answer.
pub fn extras_answer(
    rt: &Runtime,
    ctx: &OpContext,
    request: &ExtrasListRequest,
) -> Result<ExtrasAnswer, CoreError> {
    let _lease = skill_studio_core::ports::acquire_shared(rt.ports.leases.as_ref(), &rt.scope)?;
    let report = skill_studio_core::ops::extras(
        rt,
        ctx,
        &skill_studio_core::extras::ExtrasRequest::default(),
    )?;
    let names = project_names(
        rt,
        report.entries.iter().filter_map(|e| e.project.as_deref()),
    );
    Ok(build_extras(&report, request, &names, |path| {
        rt.scope.display_path(path)
    }))
}

/// Read local actions without scanning the library or the use index.
pub fn usage_actions(
    rt: &Runtime,
    ctx: &OpContext,
    request: &UsageRequest,
) -> Result<UsageActions, CoreError> {
    if request
        .days
        .is_some_and(|days| !(1..=DEFAULT_USAGE_DAYS).contains(&days))
    {
        return Err(invalid("days must be between 1 and 30."));
    }
    if request.since.is_some()
        || request.until.is_some()
        || request.agent.is_some()
        || request.skill.is_some()
        || request.by != UsageBy::Skill
        || request.include_zero
        || request.compare
        || request.not_used_by.is_some()
        || request.sessions
    {
        return Err(invalid(
            "actions accepts only days, project, limit, cursor, fields and detail.",
        ));
    }
    let report = skill_studio_core::skill_sessions::actions::report(
        rt,
        ctx,
        &skill_studio_core::skill_sessions::SkillSessionsRequest {
            project_path: request.project.clone(),
            sessions: None,
        },
        request.days,
    )?;
    Ok(UsageActions {
        report,
        ..UsageActions::default()
    })
}

/// The `usage` answer over the use index, plus recent sessions on request.
pub fn usage_answer(
    rt: &Runtime,
    ctx: &OpContext,
    request: &UsageRequest,
    cache: Option<&Path>,
) -> Result<UsageAnswer, CoreError> {
    if request.include_zero && (request.compare || request.by != UsageBy::Skill) {
        return Err(invalid(
            "include_zero requires grouping by skill without compare.",
        ));
    }
    if request.compare {
        return crate::agent_reads::usage_compare_answer(rt, ctx, request, cache);
    }
    if request.not_used_by.is_some() {
        return Err(invalid("not_used_by needs compare: true."));
    }
    let days = request.days.unwrap_or(DEFAULT_USAGE_DAYS);
    let now = rt.ports.clock.now();
    let filter = UsageFilter {
        harness: request.agent.as_ref().map(ToString::to_string),
        projects: request.project.iter().cloned().collect(),
        since: parse_time("since", request.since.as_deref())?,
        until: parse_time("until", request.until.as_deref())?,
        top: None,
    }
    .checked_window(days, now)
    .map_err(invalid)?;
    let inventory = skill_studio_core::ops::scan_for_usage_counts(rt, ctx)?;
    let mut usage = SkillUsage::open(cache);
    let report = usage.report_for_runtime(rt, &inventory, days, now, &filter);
    let names = ProjectNames::for_inventory(&inventory);
    let in_scope: Vec<&Path> = rt
        .scope
        .projects
        .iter()
        .map(|p| p.lexical.as_path())
        .collect();
    let project_label = |path: &str| {
        let path = Path::new(path);
        if in_scope.contains(&path) {
            format!("project:{}", names.project_label(path))
        } else {
            rt.scope.display_path(path)
        }
    };
    let full = request.detail == AnswerDetail::Full;
    let tallies: Vec<UsageTally> = report
        .rows
        .into_iter()
        .filter(|row| request.skill.as_ref().is_none_or(|s| *s == row.skill))
        .map(|row| UsageTally {
            unused: row.recent_uses == 0 && report.unused.binary_search(&row.skill).is_ok(),
            skill: row.skill,
            uses: row.recent_uses,
            last_used: row.last_used,
            agents: row.agents,
            triggers: if full && request.by == UsageBy::Skill {
                row.triggers.into_iter().filter(|(_, n)| *n > 0).collect()
            } else {
                Default::default()
            },
            projects: row
                .projects
                .iter()
                .map(|(path, uses)| (project_label(path), *uses))
                .fold(
                    std::collections::BTreeMap::new(),
                    |mut all, (label, uses)| {
                        *all.entry(label).or_insert(0) += uses;
                        all
                    },
                ),
        })
        .collect();
    let mut notes = crate::usage_report::history_notes(&report.history_status, &rt.ports.catalog);
    let mut partial = report.partial;
    notes.extend(inventory.unread_notes());
    let window_since = filter
        .since
        .unwrap_or_else(|| filter.until.unwrap_or(now) - chrono::Duration::days(days.into()));
    let in_window = |at: Option<&str>| {
        at.and_then(|at| DateTime::parse_from_rfc3339(at).ok())
            .is_some_and(|at| at >= window_since && filter.until.is_none_or(|until| at < until))
    };
    let mut sessions = Vec::new();
    if request.sessions {
        match skill_studio_core::skill_sessions::skill_sessions_filtered(
            rt,
            ctx,
            &skill_studio_core::skill_sessions::SkillSessionsRequest {
                // A recorded project outside the scope has no skill list
                // to read; the filter below keeps its sessions by folder.
                project_path: request
                    .project
                    .clone()
                    .filter(|p| in_scope.contains(&p.as_path())),
                sessions: None,
            },
            // Filtered before each agent's read limit, so newer sessions
            // elsewhere do not push this project's or agent's out.
            &skill_studio_core::skill_sessions::SessionFilter {
                // Rebuilt from its parts so `/work/` reads the same folder as `/work`.
                recorded_project: request
                    .project
                    .as_ref()
                    .map(|project| project.components().collect()),
                agent: request.agent.clone(),
            },
        ) {
            Ok(report) => {
                if read_sessions_cut(&report.sessions) {
                    partial = true;
                    notes.push(format!(
                        "Only the newest {} sessions per agent were read, so older sessions in the window may be missing.",
                        skill_studio_core::skill_sessions::DEFAULT_SESSIONS
                    ));
                }
                sessions = report
                    .sessions
                    .into_iter()
                    .filter(|s| in_window(s.at.as_deref()))
                    .filter(|s| {
                        request.project.as_ref().is_none_or(|project| {
                            s.project_path.as_deref().map(Path::new) == Some(project.as_path())
                        })
                    })
                    .filter(|s| request.agent.as_ref().is_none_or(|a| *a == s.harness))
                    .filter(|s| {
                        request.skill.as_ref().is_none_or(|skill| {
                            s.used.iter().any(|u| u.skill == *skill)
                                || s.missed.iter().any(|m| m.skill == *skill)
                        })
                    })
                    .map(|s| UsageSession {
                        agent: s.harness.to_string(),
                        at: s.at,
                        project: s.project_path.as_deref().map(project_label),
                        used: s.used.into_iter().map(|u| u.skill).collect(),
                        missed: s.missed.into_iter().map(|m| m.skill).collect(),
                    })
                    .collect();
                sessions.sort_by(|a, b| b.at.cmp(&a.at));
                use skill_studio_core::skill_sessions::SessionRecords;
                for agent in &report.agents {
                    let id = agent.harness.to_string();
                    if !tallies.iter().any(|t| t.agents.contains_key(&id))
                        && !sessions.iter().any(|s| s.agent == id)
                    {
                        continue;
                    }
                    match agent.records {
                        SessionRecords::ListingAndUses => {}
                        SessionRecords::UsesOnly => notes.push(format!(
                            "{id} does not record sessions Skill Studio can read, so its uses count in the totals and no session lists them."
                        )),
                        SessionRecords::SavedGuidance => notes.push(format!(
                            "{id} session rows list no skill loads; its uses count only in the totals.{}",
                            if agent.harness.as_str() == skill_studio_core::identity::AgentId::OPEN_CODE {
                                " A session's time is its last update."
                            } else {
                                ""
                            }
                        )),
                    }
                }
            }
            Err(error) => {
                partial = true;
                notes.push(format!("Sessions could not be read: {}", error.text()));
            }
        }
    }
    let window = UsageWindow {
        days: (filter.since.is_none() && filter.until.is_none()).then_some(days),
        since: window_since.to_rfc3339(),
        until: filter.until.map(|at| at.to_rfc3339()),
    };
    let mut answer = build_usage(window, &tallies, request, sessions, partial, notes);
    if full {
        answer.observations = report.observations;
        for gap in &mut answer.observations {
            gap.path = rt.scope.display_path(&gap.path).into();
        }
    }
    Ok(answer)
}

/// True when an agent's session list reached the read limit, so older
/// sessions in the window may be missing.
fn read_sessions_cut(sessions: &[skill_studio_core::skill_sessions::SessionSummary]) -> bool {
    let mut per_agent = std::collections::BTreeMap::new();
    for session in sessions {
        *per_agent.entry(&session.harness).or_insert(0_usize) += 1;
    }
    per_agent
        .values()
        .any(|count| *count >= skill_studio_core::skill_sessions::DEFAULT_SESSIONS)
}

/// The `history` answer: changes in the window older than `cursor`,
/// newest first, and the interrupted changes. `rt` must open the real
/// history.
pub fn history_answer(
    rt: &Runtime,
    ctx: &OpContext,
    request: &HistoryRequest,
) -> Result<HistoryAnswer, CoreError> {
    let now = rt.ports.clock.now();
    let since = parse_time("since", request.since.as_deref())?
        .unwrap_or_else(|| now - chrono::Duration::days(HISTORY_DEFAULT_DAYS));
    let until = parse_time("until", request.until.as_deref())?;
    if until.is_some_and(|until| until <= since) {
        return Err(invalid("until must be after since."));
    }
    let cursor = request.cursor.as_deref().map(str::trim);
    if let Some(cursor) = cursor.filter(|c| ulid::Ulid::from_string(c).is_err()) {
        return Err(invalid(format!(
            "Invalid cursor {cursor}. Pass the page's next, or call again without a cursor."
        )));
    }
    let _lease = skill_studio_core::ports::acquire_shared(rt.ports.leases.as_ref(), &rt.scope)?;
    let mut page_start = cursor.map(|c| EventId(c.to_owned()));
    let mut after = page_start.clone();
    let mut events = Vec::new();
    let mut more = false;
    let limit = request
        .limit
        .filter(|n| *n > 0)
        .unwrap_or(HISTORY_PAGE_ROWS)
        .min(HISTORY_PAGE_ROWS);
    let list = |after, rows, check_drift| {
        skill_studio_core::ops::list_events(
            rt,
            ctx,
            &ListEventsRequest {
                skill: request.skill.clone().map(SkillName),
                limit: u32::try_from(rows).unwrap_or(u32::MAX),
                after,
                check_drift,
            },
        )
    };
    let batch_rows = if until.is_some() {
        HISTORY_PAGE_ROWS
    } else {
        limit
    } + 1;
    'read: loop {
        let batch = list(after, batch_rows, false)?;
        let full_batch = batch.len() == batch_rows;
        after = batch.last().map(|event| event.id.clone());
        for event in batch {
            if until.is_some_and(|until| event.ts >= until) {
                page_start = Some(event.id);
                continue;
            }
            if event.ts < since {
                break 'read;
            }
            if events.len() == limit {
                more = true;
                break 'read;
            }
            events.push(event);
        }
        if !full_batch {
            break;
        }
    }
    let names = project_names(rt, events.iter().filter_map(|e| e.project_path.as_deref()));
    let full = request.detail == AnswerDetail::Full;
    let changes = events
        .into_iter()
        .map(|event| HistoryChange {
            at: event.ts,
            kind: event.kind,
            skill: event.skill.0,
            agent: event.harness.as_ref().map(ToString::to_string),
            r#where: match (event.scope.as_deref(), &event.project_path) {
                (_, Some(project)) => Some(format!("project:{}", names.project_label(project))),
                (Some("global"), None) => Some("global".to_owned()),
                _ => None,
            },
            status: (event.status != "done").then_some(event.status),
            undo: (event.restore == skill_studio_core::dto::RestoreCapability::Yes)
                .then(|| event.id.0.clone()),
            // Unchecked is the longest drift value. Reserve its bytes before checking files.
            drift: request.check_drift.then_some(event.drift),
            id: full.then(|| event.id.clone()),
            cursor: event.id.0,
            restore: full.then_some(event.restore),
            scope: event.scope.filter(|_| full),
            project_path: event.project_path.filter(|_| full),
            backup_dir: event.backup_dir.filter(|_| full),
        })
        .collect();
    let mut notes = Vec::new();
    let interrupted = match skill_studio_core::ops::recovery_list(rt, ctx) {
        // A `Pending` plan belongs to a change still running, or to one
        // the next write recovers; only `Interrupted` blocks writes.
        Ok(report) => report
            .plans
            .into_iter()
            .filter(|plan| plan.status == skill_studio_core::ports::PlanStatus::Interrupted)
            .map(|plan| InterruptedChange {
                id: plan.id.0,
                change: plan.label,
                at: plan.created_at,
                paths: plan.touched_paths.len(),
            })
            .collect(),
        Err(error) => {
            notes.push(format!(
                "Interrupted changes could not be read: {}",
                error.text()
            ));
            Vec::new()
        }
    };
    let mut answer = build_history(since, until, changes, more, interrupted, request, notes);
    // File checks can be expensive. Restrict them to the rows on this page
    // after applying both dates, the row limit and the byte budget.
    if request.check_drift && !answer.changes.is_empty() {
        let checked = list(page_start, answer.changes.len(), true)?;
        for (change, event) in answer.changes.iter_mut().zip(checked) {
            if change.cursor == event.id.0 {
                change.drift = Some(event.drift);
            }
        }
    }
    Ok(answer)
}

/// The `packs` answer from local files.
pub fn packs_answer(
    rt: &Runtime,
    ctx: &OpContext,
    request: &PacksRequest,
) -> Result<PacksAnswer, CoreError> {
    let report = skill_studio_core::pack::pack_list_with_commands(
        rt,
        ctx,
        &PackListRequest {
            project_path: request.project_path.clone(),
            remote: false,
        },
        None,
        request.detail == AnswerDetail::Full,
    )?;
    let names = pack_projects(rt, &report);
    let mut answer = build_packs(&report, request, &names, &rt.scope);
    if report.completeness == Completeness::Partial {
        answer.mark_partial(SKILL_FOLDERS_UNREAD.to_owned());
    }
    Ok(answer)
}

fn pack_projects(rt: &Runtime, report: &PackReport) -> ProjectNames {
    project_names(
        rt,
        report
            .packs
            .iter()
            .flat_map(|pack| &pack.scopes)
            .filter_map(|s| s.project()),
    )
}

/// Stops the pack check when the request is cancelled, or when the skill
/// check failed and nothing will read the packs.
struct PackCheckCancel {
    request: Arc<dyn CancelToken>,
    skills_failed: AtomicBool,
}

impl CancelToken for PackCheckCancel {
    fn is_cancelled(&self) -> bool {
        self.skills_failed.load(Ordering::Acquire) || self.request.is_cancelled()
    }
}

/// The `check_updates` answer: asks each skill's source, and with `packs`
/// each git pack's source at the same time. A pack check that fails as a
/// whole leaves the skill answer, marked partial.
pub fn check_updates_answer(
    rt: &Runtime,
    ctx: &OpContext,
    request: &CheckUpdatesRequest,
    packs: Option<&dyn skill_studio_core::pack::PackRemote>,
) -> Result<CheckUpdatesAnswer, CoreError> {
    if let Some(scan) = request.skill_scan() {
        if request.pack.is_some() || request.project_path.is_some() {
            return Err(invalid("Use skill filters or a pack check separately"));
        }
        let report = crate::check_for_updates(rt, ctx, &scan)?;
        let mut answer = build_skill_versions(&report.records, request.detail);
        if report.completeness == Completeness::Partial {
            answer.mark_partial(SKILL_FOLDERS_UNREAD.to_owned());
        }
        return Ok(answer);
    }
    if let Some(source) = &request.pack {
        // Select before fetching. A check for one pack must not contact
        // other packs or run the separate skill update check.
        let project_path = request.project_path.clone();
        let report = if source == "*" {
            skill_studio_core::ops::pack_list(
                rt,
                ctx,
                &PackListRequest {
                    project_path,
                    remote: true,
                },
                packs,
            )?
        } else {
            skill_studio_core::ops::pack_show(
                rt,
                ctx,
                &PackShowRequest {
                    source: source.clone(),
                    project_path,
                    remote: true,
                },
                packs,
            )?
        };
        let mut answer = CheckUpdatesAnswer::default();
        if report.completeness == Completeness::Partial {
            answer.mark_partial(SKILL_FOLDERS_UNREAD.to_owned());
        }
        add_pack_updates(&mut answer, &report, request, &pack_projects(rt, &report));
        return Ok(answer);
    }
    if request.project_path.is_some() {
        return Err(invalid("project_path needs a pack source or pack: \"*\""));
    }
    let cancel = Arc::new(PackCheckCancel {
        request: ctx.cancel.clone(),
        skills_failed: AtomicBool::new(false),
    });
    // A context tracks one running operation, so the pack check has its own.
    let pack_ctx = OpContext::with_cancel(ctx.correlation_id.clone(), cancel.clone());
    let (skills, packs) = std::thread::scope(|scope| {
        let packs = packs.map(|remote| {
            let check = || {
                let list = PackListRequest {
                    project_path: None,
                    remote: true,
                };
                skill_studio_core::ops::pack_list(rt, &pack_ctx, &list, Some(remote))
            };
            #[cfg(feature = "telemetry")]
            let check = crate::telemetry::CommandSpan::bind_current(check);
            scope.spawn(check)
        });
        let skills = crate::check_for_updates(rt, ctx, &ScanRequest::default());
        if skills.is_err() {
            cancel.skills_failed.store(true, Ordering::Release);
        }
        let packs = packs.map(|check| {
            check
                .join()
                .unwrap_or_else(|panic| std::panic::resume_unwind(panic))
        });
        (skills, packs)
    });
    let report = skills?;
    let mut answer = build_check_updates(&report.records, request.detail);
    if report.completeness == Completeness::Partial {
        answer.mark_partial(SKILL_FOLDERS_UNREAD.to_owned());
    }
    match packs {
        Some(Ok(report)) => {
            if report.completeness == Completeness::Partial {
                answer.mark_partial(SKILL_FOLDERS_UNREAD.to_owned());
            }
            add_pack_updates(&mut answer, &report, request, &pack_projects(rt, &report));
        }
        Some(Err(error)) => {
            answer.mark_partial(format!("Packs could not be checked: {}", error.text()));
        }
        None => {}
    }
    Ok(answer)
}
