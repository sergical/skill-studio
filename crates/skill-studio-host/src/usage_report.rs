//! Per-skill use counts over a rolling window of days, shared by the CLI's
//! `usage` command and the MCP server's `skill_usage` tool so both answer
//! "which skills did I not use?" the same way. Every window sits inside the
//! last [`HISTORY_DAYS`] days: older history is not counted.
//!
//! The desktop app owns the use cache (`skill-uses.json` in its app data
//! folder). This module only ever reads it. [`SkillUsage::open`] starts from
//! that cache or the CLI and MCP one beside it, so a refresh re-reads only
//! what changed, and saves each refresh to the second.

use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};

use chrono::{DateTime, Utc};
use serde::Serialize;
use skill_studio_core::agent::skill_facts::{readers_of_copies, skill_usage_state, UsageState};
use skill_studio_core::discovery_sources::DiscoverySources;
use skill_studio_core::dto::{Completeness, Inventory};
use skill_studio_core::harness::HarnessCatalog;
use skill_studio_core::identity::{RootKind, RootScope};
use skill_studio_core::ops::{OpStatus, Outcome};
use skill_studio_core::skill_health::HistoryStatus;
use skill_studio_core::skill_uses::{
    history_start, SkillInvocation, SkillTrigger, SkillTriggerCounts, HISTORY_DAYS,
};
use skill_studio_core::view::ViewList;

use crate::fs::RealFs;
use crate::skill_uses::{is_retained_usage, SkillInvocationIndex};

/// The window `usage` and `skill_usage` use when the caller names none: the
/// whole history.
pub const DEFAULT_USAGE_DAYS: u32 = HISTORY_DAYS;

/// Tauri's application-data folder under the operating system's data directory.
pub(crate) fn desktop_app_data_path(data_dir: &Path) -> PathBuf {
    data_dir.join("com.skillstudio.app")
}

/// The desktop app's use cache under the platform data folder (`dirs::data_dir()`,
/// `~/Library/Application Support` on macOS): Tauri's `app_data_dir()` for
/// the `com.skillstudio.app` identifier, joined with the file name the app
/// writes.
pub fn desktop_usage_cache_path(data_dir: &Path) -> PathBuf {
    desktop_app_data_path(data_dir).join("skill-uses.json")
}

/// The CLI and MCP cache beside the desktop cache. Only the desktop app writes the desktop cache.
pub fn cli_usage_cache_path(desktop_cache: &Path) -> PathBuf {
    desktop_cache.with_file_name("cli-skill-uses.json")
}

/// One installed skill's uses.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, schemars::JsonSchema)]
pub struct SkillUsageRow {
    /// Distinct (harness, normalized session identity) pairs for the standalone review-date report.
    #[serde(skip_serializing)]
    #[schemars(skip)]
    pub sessions: usize,
    /// Uses in the last `days` days, by trigger.
    pub triggers: BTreeMap<String, u32>,
    /// The skill's name.
    #[schemars(extend("x-untrusted" = true))]
    pub skill: String,
    /// Uses inside the report window: `since`..`until`, or the last `days`.
    pub recent_uses: u32,
    /// The most recent use in the last 30 days, outside the window too,
    /// RFC 3339, or `None` when not used in that time.
    pub last_used: Option<String>,
    /// Uses in the last `days` days, by agent id.
    pub agents: BTreeMap<String, u32>,
    /// Uses in the window, by agent and how each started, for `compare`.
    #[serde(skip_serializing)]
    #[schemars(skip)]
    pub agent_triggers: BTreeMap<String, SkillTriggerCounts>,
    /// Uses in the window, by the recorded project folder, for the schema 2
    /// `usage` read.
    #[serde(skip_serializing)]
    #[schemars(skip)]
    pub projects: BTreeMap<String, u32>,
}

/// Uses for every installed, not parked skill over one window.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, schemars::JsonSchema)]
pub struct UsageReport {
    #[serde(skip)]
    #[schemars(skip)]
    pub(crate) history_status: BTreeMap<String, HistoryStatus>,
    /// Roots or files whose history was unavailable or skipped.
    pub observations: Vec<crate::skill_uses::UsageObservation>,
    /// Window used by the tally.
    #[serde(flatten)]
    pub window: skill_studio_core::usage_window::UsageWindow,
    /// Skills not used in the window first, by name; then the rest, most
    /// used first.
    pub rows: Vec<SkillUsageRow>,
    /// Own skills with zero uses and readable history from an agent that loads them, in name order.
    /// Empty when the caller asked for the top rows only.
    #[schemars(extend("x-untrusted" = true))]
    pub unused: Vec<String>,
    /// Set when some session history could not be read, so a skill in
    /// `unused` may still have uses that were not counted, or when the scan
    /// skipped a root, so `rows` may miss a skill.
    pub partial: bool,
}

impl Outcome for UsageReport {
    const LISTS: &'static [ViewList<'static>] = &[
        ViewList::new("/rows", &["/skill"]),
        ViewList::new("/unused", &[]),
    ];

    fn status(&self) -> OpStatus {
        if self.partial {
            OpStatus::Partial
        } else {
            OpStatus::Ok
        }
    }
}

/// An in-memory use index that stays alive across reports, so a
/// long-running caller (the MCP server) re-reads only what changed between
/// two calls.
#[derive(Debug, Clone, Default)]
pub struct SkillUsage {
    index: SkillInvocationIndex,
    loaded_index: SkillInvocationIndex,
    /// Where each refresh is saved: the CLI and MCP cache, never the desktop one.
    save_to: Option<PathBuf>,
}

/// Optional exact matches over recorded history. Paths use lexical path equality.
#[derive(Debug, Clone, Default, Serialize)]
pub struct UsageFilter {
    /// Exact recorded harness id, or all harnesses.
    pub harness: Option<String>,
    /// Exact recorded project paths, or all projects when empty.
    pub projects: Vec<PathBuf>,
    /// Start of the window. Replaces `days` before the end when set.
    pub since: Option<DateTime<Utc>>,
    /// End of the window, not included. Absent counts up to now and later.
    pub until: Option<DateTime<Utc>>,
    /// Keep only this many rows, most used first, and no unused skills.
    pub top: Option<usize>,
}

/// How far before the history start a window may start and still be
/// answered, from the history start. An agent that works out "30 days ago"
/// passes it seconds to minutes later, when that time has slipped out of
/// the rolling history: agent-bench runs took 20 s at the median and up to
/// 161 s from the prompt to the answer. Five minutes covers them with room
/// to spare and is 0.01% of the 30 days, so a start that far back still
/// means "the whole history".
pub const HISTORY_START_TOLERANCE: chrono::Duration = chrono::Duration::seconds(5 * 60);

impl UsageFilter {
    /// Returns the filter to count with. Rejects a window that holds no
    /// time (`since` at or after `until`, or after `now` when there is no
    /// `until`), which would report every skill as unused. Also rejects a
    /// window that starts before the history ([`HISTORY_DAYS`] days before
    /// `now`, to the second), by `days`, by `since` or by an old `until`,
    /// which would report uses that are not counted. A start up to
    /// [`HISTORY_START_TOLERANCE`] before the history moves to the history
    /// start instead, so the window echo names the start that was counted.
    pub fn checked_window(&self, days: u32, now: DateTime<Utc>) -> Result<UsageFilter, String> {
        let end = self.until.unwrap_or(now);
        if let Some(since) = self.since.filter(|since| *since >= end) {
            return Err(format!(
                "the usage window is empty: since {} is not before {}",
                since.to_rfc3339(),
                end.to_rfc3339()
            ));
        }
        let history = history_start(now);
        let too_old = || {
            format!(
                "Skill Studio counts only the last {HISTORY_DAYS} days of history: \
                 the window must start at {} or later",
                history.to_rfc3339_opts(chrono::SecondsFormat::Secs, true)
            )
        };
        // Checked first, so `days` stays small enough to subtract from a date.
        if self.since.is_none() && days > HISTORY_DAYS {
            return Err(too_old());
        }
        // `until` can be any date the parser takes, down to chrono's minimum, so the
        // subtraction is checked; a start before that minimum is before the history too.
        let start = match self.since {
            Some(since) => since,
            None => end
                .checked_sub_signed(chrono::Duration::days(i64::from(days)))
                .ok_or_else(too_old)?,
        };
        if start >= history {
            return Ok(self.clone());
        }
        if start < history - HISTORY_START_TOLERANCE || history >= end {
            return Err(too_old());
        }
        Ok(UsageFilter {
            since: Some(history),
            ..self.clone()
        })
    }
}

/// Reads a window bound: `YYYY-MM-DD` (start of that day, UTC) or RFC 3339.
pub fn parse_usage_time(text: &str) -> Result<DateTime<Utc>, String> {
    if let Ok(day) = chrono::NaiveDate::parse_from_str(text, "%Y-%m-%d") {
        return Ok(day.and_time(chrono::NaiveTime::MIN).and_utc());
    }
    DateTime::parse_from_rfc3339(text)
        .map(|at| at.with_timezone(&Utc))
        .map_err(|_| format!("`{text}` is not a date (YYYY-MM-DD) or an RFC 3339 time"))
}

pub(crate) struct UsageHistory {
    pub(crate) history_status: BTreeMap<String, HistoryStatus>,
    pub(crate) rows: Vec<SkillUsageRow>,
    pub(crate) observations: Vec<crate::skill_uses::UsageObservation>,
    pub(crate) agents_with_history: BTreeSet<String>,
}

pub(crate) fn history_notes(
    statuses: &BTreeMap<String, HistoryStatus>,
    catalog: &HarnessCatalog,
) -> Vec<String> {
    statuses
        .iter()
        .filter(|(_, status)| status.is_gap())
        .map(|(agent, status)| {
            let name = catalog
                .facts
                .iter()
                .find(|f| f.id.as_str() == agent)
                .map_or(agent.as_str(), |f| f.display_name.as_str());
            status.explanation(name)
        })
        .collect()
}

impl UsageHistory {
    fn into_report(
        self,
        inventory: &Inventory,
        catalog: &HarnessCatalog,
        days: u32,
        selection: &UsageFilter,
    ) -> UsageReport {
        // Zero-use rows are first, sorted by skill name. Top-only reports have none.
        let zero_rows = &self.rows[..self.rows.partition_point(|row| row.recent_uses == 0)];
        let mut unused = Vec::new();
        if !zero_rows.is_empty() && !self.agents_with_history.is_empty() {
            for skill in &inventory.skills {
                if zero_rows
                    .binary_search_by(|row| row.skill.cmp(&skill.name.0))
                    .is_err()
                {
                    continue;
                }
                let copies: Vec<_> = skill
                    .deployments
                    .iter()
                    .filter(|copy| {
                        !matches!(copy.root.kind, RootKind::PluginCache(_))
                            && match &copy.root.scope {
                                RootScope::Global => true,
                                RootScope::Project(project) => {
                                    selection.projects.is_empty()
                                        || selection.projects.contains(&project.0)
                                }
                            }
                    })
                    .collect();
                let readers = readers_of_copies(&copies, catalog);
                if skill_usage_state(0, &readers, &self.agents_with_history, &self.history_status)
                    == UsageState::Unused
                {
                    unused.push(skill.name.0.clone());
                }
            }
            unused.sort();
        }
        UsageReport {
            window: skill_studio_core::usage_window::UsageWindow::new(
                days,
                selection.since,
                selection.until,
            ),
            rows: self.rows,
            unused,
            partial: !self.observations.is_empty(),
            observations: self.observations,
            history_status: self.history_status,
        }
    }
}

impl SkillUsage {
    /// Uses the runtime's resolved Codex root instead of ambient `CODEX_HOME`.
    pub fn set_codex_home(&mut self, root: PathBuf) {
        self.loaded_index.set_codex_home(root.clone());
        self.index.set_codex_home(root);
    }

    /// Seeds the index from `cache` when given. Never writes the file.
    pub fn load_read_only(cache: Option<&Path>) -> Self {
        let index = cache
            .map(SkillInvocationIndex::load_read_only)
            .unwrap_or_default();
        Self {
            loaded_index: index.clone(),
            index,
            save_to: None,
        }
    }

    /// Starts from the newest cache this version can read, the desktop app's
    /// or the CLI and MCP one beside it, and saves each refresh to the second,
    /// so the next read in any process parses only what changed. Without a
    /// `desktop_cache` (another home) it neither loads nor saves.
    pub fn open(desktop_cache: Option<&Path>) -> Self {
        let Some(desktop) = desktop_cache else {
            return Self::default();
        };
        let own = cli_usage_cache_path(desktop);
        let modified = |path: &Path| std::fs::metadata(path).and_then(|m| m.modified()).ok();
        let mut seeds = [own.as_path(), desktop];
        if modified(desktop) > modified(&own) {
            seeds.reverse();
        }
        let index = seeds
            .into_iter()
            .map(SkillInvocationIndex::load_read_only)
            .find(SkillInvocationIndex::is_reusable)
            .unwrap_or_default();
        Self {
            loaded_index: index.clone(),
            index,
            save_to: Some(own),
        }
    }

    /// The report is right without the cache, so a failed save only costs
    /// the next read its time.
    fn save_refresh(&mut self) {
        let Some(path) = &self.save_to else { return };
        match self.save_cache(path) {
            Ok(()) if self.index != self.loaded_index => self.loaded_index = self.index.clone(),
            Ok(()) => {}
            Err(error) => eprintln!("Could not save usage cache: {error}"),
        }
    }

    /// Atomically saves a caller-owned cache. The desktop cache must not be used here.
    pub fn save_cache(&self, path: &Path) -> Result<(), String> {
        if path.exists() && self.index == self.loaded_index {
            return Ok(());
        }
        let temporary = path.with_extension(format!("{}.tmp", ulid::Ulid::generate()));
        let result = self
            .index
            .save(&temporary)
            .and_then(|()| std::fs::rename(&temporary, path).map_err(|error| error.to_string()));
        if result.is_err() {
            let _ = std::fs::remove_file(&temporary);
            let _ = std::fs::remove_file(temporary.with_extension("tmp.tmp"));
        }
        result
    }

    /// Refreshes the index from `home`'s agent session history, in memory
    /// only, and counts uses of every skill in `inventory` that is not
    /// parked over the `days` days before `now`.
    pub fn report(
        &mut self,
        home: &Path,
        inventory: &Inventory,
        days: u32,
        now: DateTime<Utc>,
    ) -> UsageReport {
        self.report_filtered(home, inventory, days, now, &UsageFilter::default())
    }

    /// Reports uses that match the optional harness and project filters.
    pub fn report_filtered(
        &mut self,
        home: &Path,
        inventory: &Inventory,
        days: u32,
        now: DateTime<Utc>,
        selection: &UsageFilter,
    ) -> UsageReport {
        self.history(
            home,
            inventory,
            days,
            now,
            selection,
            &active_skill_names(inventory),
        )
        .into_report(inventory, &HarnessCatalog::builtin(), days, selection)
    }

    /// Uses the same agent roots and reading rules as the scan.
    pub fn report_for_runtime(
        &mut self,
        rt: &skill_studio_core::ports::Runtime,
        inventory: &Inventory,
        days: u32,
        now: DateTime<Utc>,
        selection: &UsageFilter,
    ) -> UsageReport {
        self.history_for_scope(
            &rt.scope,
            inventory,
            days,
            now,
            selection,
            &active_skill_names(inventory),
        )
        .into_report(inventory, &rt.ports.catalog, days, selection)
    }

    pub(crate) fn history_for_scope(
        &mut self,
        scope: &skill_studio_core::NormalizedScope,
        inventory: &Inventory,
        days: u32,
        now: DateTime<Utc>,
        selection: &UsageFilter,
        installed: &BTreeSet<String>,
    ) -> UsageHistory {
        self.set_codex_home(scope.codex_home.clone());
        self.history(
            &scope.home.canonical,
            inventory,
            days,
            now,
            selection,
            installed,
        )
    }

    /// Tallies the requested names and records which agents have any observed
    /// use in the retained history, including uses of skills since removed.
    pub(crate) fn history(
        &mut self,
        home: &Path,
        inventory: &Inventory,
        days: u32,
        now: DateTime<Utc>,
        selection: &UsageFilter,
        installed: &BTreeSet<String>,
    ) -> UsageHistory {
        // Parking changes shared copies for every agent. An agent added
        // after desktop setup can already be using a skill.
        let sources = DiscoverySources::read(&RealFs::new(), home);
        let harness = selection.harness.as_deref().map(|id| {
            skill_studio_core::identity::AgentId::parse_harness(id)
                .map_or_else(|_| id.to_owned(), |agent| agent.to_string())
        });
        let end = selection.until.unwrap_or(now);
        let cutoff = selection
            .since
            .unwrap_or_else(|| end - chrono::Duration::days(i64::from(days)));
        let refresh = self
            .index
            .refresh_all(home, &sources, cutoff, harness.as_deref());
        self.save_refresh();

        let mut observations = refresh.observations;
        if inventory.completeness == Completeness::Partial {
            observations.push(crate::skill_uses::UsageObservation {
                path: home.to_path_buf(),
                reason: format!(
                    "Installed skill scan is partial: {}",
                    inventory
                        .observations
                        .iter()
                        .map(|o| o.message.as_str())
                        .collect::<BTreeSet<_>>()
                        .into_iter()
                        .collect::<Vec<_>>()
                        .join("; ")
                ),
            });
        }
        observations.sort();
        observations.dedup();
        let history = history_start(now);
        let mut by_skill: BTreeMap<&str, Tally> = installed
            .iter()
            .map(|name| (name.as_str(), Tally::default()))
            .collect();
        let selected: Vec<_> = self
            .index
            .all_uses()
            .filter(|u| is_retained_usage(u, history, &sources))
            .filter(|u| {
                harness.as_deref().is_none_or(|id| id == u.harness)
                    && (selection.projects.is_empty()
                        || selection.projects.iter().any(|p| {
                            u.project_path
                                .as_deref()
                                .is_some_and(|recorded| Path::new(recorded) == p)
                        }))
            })
            .collect();
        let mut agents_with_history = BTreeSet::new();
        for use_ in &selected {
            agents_with_history.insert(use_.harness.as_str());
            if let Some(tally) =
                installed_name(&use_.skill, installed).and_then(|name| by_skill.get_mut(name))
            {
                if tally.last_used.is_none_or(|last| use_.at > last) {
                    tally.last_used = Some(use_.at);
                }
            }
        }
        for use_ in session_uses(
            selected
                .into_iter()
                .filter(|u| u.at >= cutoff && selection.until.is_none_or(|until| u.at < until)),
            installed,
        ) {
            let Some(tally) =
                installed_name(&use_.skill, installed).and_then(|name| by_skill.get_mut(name))
            else {
                continue;
            };
            tally.recent += 1;
            *tally.agents.entry(use_.harness.clone()).or_insert(0) += 1;
            if let Some(project) = &use_.project_path {
                *tally.projects.entry(project.clone()).or_insert(0) += 1;
            }
            if let Some(session) = use_.use_session.as_ref().or(use_.session.as_ref()) {
                tally
                    .sessions
                    .insert((use_.harness.clone(), session.clone()));
            }
            let counts = tally
                .agent_triggers
                .entry(use_.harness.clone())
                .or_default();
            let (trigger, count) = match use_.trigger {
                SkillTrigger::User => ("user", &mut counts.user),
                SkillTrigger::Agent => ("agent", &mut counts.agent),
                SkillTrigger::FileRead => ("file_read", &mut counts.file_read),
            };
            *count += 1;
            *tally.triggers.entry(trigger.to_string()).or_default() += 1;
        }

        let mut rows: Vec<SkillUsageRow> = by_skill
            .into_iter()
            .map(|(skill, tally)| SkillUsageRow {
                skill: skill.to_string(),
                sessions: tally.sessions.len(),
                triggers: ["user", "agent", "file_read", "unknown"]
                    .into_iter()
                    .map(|key| {
                        (
                            key.to_string(),
                            tally.triggers.get(key).copied().unwrap_or(0),
                        )
                    })
                    .collect(),
                recent_uses: tally.recent,
                last_used: tally.last_used.map(|at| at.to_rfc3339()),
                agents: tally.agents,
                agent_triggers: tally.agent_triggers,
                projects: tally.projects,
            })
            .collect();
        // Stable sort over name-ordered rows: unused skills keep name order.
        rows.sort_by(|a, b| {
            (a.recent_uses > 0)
                .cmp(&(b.recent_uses > 0))
                .then(b.recent_uses.cmp(&a.recent_uses))
        });
        if let Some(top) = selection.top {
            rows.retain(|row| row.recent_uses > 0);
            rows.truncate(top);
        }

        UsageHistory {
            history_status: refresh.history_status,
            rows,
            observations,
            agents_with_history: agents_with_history.into_iter().map(str::to_owned).collect(),
        }
    }
}

fn session_uses<'a>(
    uses: impl IntoIterator<Item = &'a SkillInvocation>,
    installed: &BTreeSet<String>,
) -> Vec<&'a SkillInvocation> {
    let mut kept = Vec::new();
    let mut by_session: BTreeMap<(&str, &str, &str), &SkillInvocation> = BTreeMap::new();
    for use_ in uses {
        let Some(skill) = installed_name(&use_.skill, installed) else {
            continue;
        };
        let Some(session) = use_.use_session.as_deref().or(use_.session.as_deref()) else {
            kept.push(use_);
            continue;
        };
        let priority =
            |u: &SkillInvocation| (u.trigger == SkillTrigger::FileRead, std::cmp::Reverse(u.at));
        by_session
            .entry((use_.harness.as_str(), session, skill))
            .and_modify(|current| {
                if priority(use_) < priority(current) {
                    *current = use_;
                }
            })
            .or_insert(use_);
    }
    kept.extend(by_session.into_values());
    kept
}

#[derive(Default)]
struct Tally {
    sessions: BTreeSet<(String, String)>,
    triggers: BTreeMap<String, u32>,
    recent: u32,
    last_used: Option<DateTime<Utc>>,
    agents: BTreeMap<String, u32>,
    agent_triggers: BTreeMap<String, SkillTriggerCounts>,
    projects: BTreeMap<String, u32>,
}

/// One-shot report for a caller that exits right after (the CLI): loads the
/// desktop cache read-only when `cache` is given, refreshes in memory, and
/// drops the index.
pub fn usage_report(
    home: &Path,
    inventory: &Inventory,
    days: u32,
    cache: Option<&Path>,
) -> UsageReport {
    SkillUsage::load_read_only(cache).report(home, inventory, days, Utc::now())
}

/// Names of skills with at least one deployment outside the parked root: a
/// parked skill is already off for every agent, so it is not a candidate
/// for "unused".
fn active_skill_names(inventory: &Inventory) -> BTreeSet<String> {
    inventory
        .skills
        .iter()
        .filter(|skill| {
            skill
                .deployments
                .iter()
                .any(|deployment| deployment.root.kind != RootKind::Parked)
        })
        .map(|skill| skill.name.0.clone())
        .collect()
}

/// The installed name a recorded use counts toward: the name itself, or the
/// `base` of a plugin-qualified `prefix:base` name, the same rule
/// the desktop's known-skill filter applies.
fn installed_name<'a>(recorded: &'a str, installed: &BTreeSet<String>) -> Option<&'a str> {
    if installed.contains(recorded) {
        return Some(recorded);
    }
    recorded
        .rsplit_once(':')
        .map(|(_, base)| base)
        .filter(|base| installed.contains(*base))
}

/// Reads history, then builds the shared core library table.
pub fn library_report(
    rt: &skill_studio_core::ports::Runtime,
    ctx: &skill_studio_core::ports::OpContext,
    request: &skill_studio_core::library::LibraryRequest,
    cache: Option<&Path>,
) -> Result<skill_studio_core::library::LibraryReport, skill_studio_core::CoreError> {
    let now = rt.ports.clock.now();
    let days = request.days.unwrap_or(DEFAULT_USAGE_DAYS);
    let filter = UsageFilter {
        since: request.since,
        until: request.until,
        ..Default::default()
    }
    .checked_window(days, now)
    .map_err(|message| {
        skill_studio_core::CoreError::new(skill_studio_core::ErrorCode::InvalidRequest, message)
    })?;
    let request = skill_studio_core::library::LibraryRequest {
        since: filter.since,
        ..request.clone()
    };
    let inventory = skill_studio_core::ops::scan_for_usage(rt, ctx)?;
    let report = SkillUsage::open(cache).history_for_scope(
        &rt.scope,
        &inventory,
        days,
        now,
        &filter,
        &active_skill_names(&inventory),
    );
    let counts: Vec<_> = report
        .rows
        .into_iter()
        .map(|row| skill_studio_core::library::LibraryUses {
            name: row.skill,
            uses: row.recent_uses,
            agents: row.agents,
        })
        .collect();
    skill_studio_core::library::library(
        rt,
        ctx,
        &inventory,
        &counts,
        &request,
        !report.observations.is_empty(),
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use skill_studio_core::dto::ScanRequest;
    use skill_studio_core::harness::HarnessCatalog;
    use skill_studio_core::identity::CorrelationId;
    use skill_studio_core::ops;
    use skill_studio_core::ports::{OpContext, Runtime};
    use skill_studio_core::scope::ProjectSelection;
    use skill_studio_core::RuntimeScope;
    use std::fs;
    use std::sync::Arc;

    /// A fixed "now" keeps every window boundary in these tests exact.
    fn now() -> DateTime<Utc> {
        DateTime::parse_from_rfc3339("2026-09-30T12:00:00Z")
            .unwrap()
            .with_timezone(&Utc)
    }

    fn days_ago(days: i64) -> String {
        (now() - chrono::Duration::days(days)).to_rfc3339()
    }

    fn write_skill(dir: &Path, name: &str) {
        let skill_dir = dir.join(name);
        fs::create_dir_all(&skill_dir).unwrap();
        fs::write(
            skill_dir.join("SKILL.md"),
            format!("---\nname: {name}\ndescription: A test skill.\n---\nBody.\n"),
        )
        .unwrap();
    }

    /// One Claude Code transcript line where the model called the Skill tool.
    fn claude_skill_line(skill: &str, at: &str) -> String {
        format!(
            r#"{{"type":"assistant","sessionId":"{at}","timestamp":"{at}","cwd":"/work","message":{{"content":[{{"type":"tool_use","name":"Skill","input":{{"skill":"{skill}"}}}}]}}}}"#
        )
    }

    struct Fixture {
        _dir: tempfile::TempDir,
        home: PathBuf,
    }

    /// A home with three skills and one Claude Code transcript:
    /// - `gamma` (universal root) used 3 and 20 days ago, once through a
    ///   plugin-qualified `tools:gamma` name;
    /// - `idle` (Claude Code root) used once, 45 days ago, before the history;
    /// - `resting` (parked root) used 2 days ago, but parked;
    /// - `ghost`, used 1 day ago, is not installed anywhere.
    fn fixture() -> Fixture {
        let dir = tempfile::tempdir().unwrap();
        let home = dir.path().canonicalize().unwrap();
        write_skill(&home.join(".agents/skills"), "gamma");
        write_skill(&home.join(".claude/skills"), "idle");
        write_skill(&home.join(".agents/skills-parked"), "resting");

        let transcript_dir = home.join(".claude/projects/-work");
        fs::create_dir_all(&transcript_dir).unwrap();
        let lines = [
            claude_skill_line("gamma", &days_ago(3)),
            claude_skill_line("tools:gamma", &days_ago(20)),
            claude_skill_line("idle", &days_ago(45)),
            claude_skill_line("resting", &days_ago(2)),
            claude_skill_line("ghost", &days_ago(1)),
        ];
        fs::write(
            transcript_dir.join("session.jsonl"),
            format!("{}\n", lines.join("\n")),
        )
        .unwrap();
        Fixture { _dir: dir, home }
    }

    fn scan(home: &Path) -> Inventory {
        let mut scope = RuntimeScope::live(home.to_path_buf(), home.join(".skill-studio/history"));
        scope.projects = ProjectSelection::Explicit { paths: Vec::new() };
        let ports = crate::default_ports(
            home.join(".skill-studio/leases"),
            Arc::new(HarnessCatalog::builtin()),
        );
        let rt = Runtime::new(&scope, ports).unwrap();
        let ctx = OpContext::uncancellable(CorrelationId("usage-test".into()));
        ops::scan(&rt, &ctx, &ScanRequest::default()).unwrap()
    }

    fn row<'a>(report: &'a UsageReport, skill: &str) -> &'a SkillUsageRow {
        report
            .rows
            .iter()
            .find(|row| row.skill == skill)
            .expect("every installed skill has a row")
    }

    #[test]
    fn reporting_resumed_history_rebuilds_old_cache_instead_of_returning_double_counts() {
        let fixture = fixture();
        let inventory = scan(&fixture.home);
        let path = fixture.home.join(".claude/projects/-work/resumed.jsonl");
        let mut record: serde_json::Value =
            serde_json::from_str(&claude_skill_line("gamma", &days_ago(1))).unwrap();
        record["uuid"] = "resumed-use".into();
        record["sessionId"] = "resumed-session".into();
        fs::write(&path, (record.to_string() + "\n").repeat(2)).unwrap();
        let cache = fixture.home.join("usage-cache.json");
        let mut index = SkillInvocationIndex::default();
        index.refresh_all(
            &fixture.home,
            &DiscoverySources::default(),
            history_start(now()),
            None,
        );
        index.save(&cache).unwrap();
        let mut old: serde_json::Value =
            serde_json::from_str(&fs::read_to_string(&cache).unwrap()).unwrap();
        old["reader_version"] = 3.into();
        for file in old["files"].as_object_mut().unwrap().values_mut() {
            file["context"]
                .as_object_mut()
                .unwrap()
                .remove("claude_records");
        }
        let doubled = skill_studio_core::skill_uses::parse_claude_code_uses(
            &fs::read_to_string(&path).unwrap(),
        );
        old["files"][path.to_str().unwrap()]["uses"] = serde_json::to_value(doubled).unwrap();
        fs::write(&cache, serde_json::to_string(&old).unwrap()).unwrap();
        let original = fs::read(&cache).unwrap();
        let report =
            SkillUsage::load_read_only(Some(&cache)).report(&fixture.home, &inventory, 30, now());
        assert_eq!(
            row(&report, "gamma").recent_uses,
            3,
            "CLI and MCP must discard stale doubled counts, and the resumed use counts once"
        );
        assert_eq!(
            fs::read(&cache).unwrap(),
            original,
            "read-only reports must leave the desktop cache untouched"
        );
    }

    #[test]
    fn usage_legacy_harness_filter_counts_sessions_instead_of_returning_zero() {
        let fixture = fixture();
        let database = fixture.home.join(".local/share/opencode/opencode.db");
        fs::create_dir_all(database.parent().unwrap()).unwrap();
        let connection = rusqlite::Connection::open(&database).unwrap();
        connection.execute_batch(
            "CREATE TABLE session_message (id TEXT PRIMARY KEY, session_id TEXT, type TEXT, time_created INTEGER, time_updated INTEGER, data TEXT);
             CREATE TABLE session (id TEXT PRIMARY KEY, directory TEXT);
             INSERT INTO session VALUES ('s1', '/work');"
        ).unwrap();
        connection
            .execute(
                "INSERT INTO session_message VALUES ('m1', 's1', 'skill', ?1, ?1, ?2)",
                rusqlite::params![
                    (now() - chrono::Duration::days(1)).timestamp_millis(),
                    r#"{"skill":"gamma"}"#
                ],
            )
            .unwrap();
        drop(connection);
        let inventory = scan(&fixture.home);
        let report = SkillUsage::default().report_filtered(
            &fixture.home,
            &inventory,
            30,
            now(),
            &UsageFilter {
                harness: Some("open-code".into()),
                ..Default::default()
            },
        );
        assert_eq!(row(&report, "gamma").sessions, 1);
    }

    #[test]
    fn review_due_returns_report_when_cache_parent_is_a_file_instead_of_failing_save() {
        let fixture = fixture();
        let mut scope = RuntimeScope::live(
            fixture.home.clone(),
            fixture.home.join(".skill-studio/history"),
        );
        scope.projects = ProjectSelection::Explicit { paths: Vec::new() };
        let rt = Runtime::new(
            &scope,
            crate::default_ports(
                fixture.home.join(".skill-studio/leases"),
                Arc::new(HarnessCatalog::builtin()),
            ),
        )
        .unwrap();
        let blocked = fixture.home.join("blocked");
        fs::write(&blocked, "file").unwrap();
        let ctx = OpContext::uncancellable(CorrelationId("review-cache".into()));
        assert!(
            crate::review_due_report(&rt, &ctx, Some(&blocked.join("skill-uses.json"))).is_ok()
        );
    }

    /// Flow: report a 30-day window over the fixture home.
    /// Expectation: `gamma` has 2 uses by claude-code (the plugin-qualified
    /// use folds into it); `idle`'s only use is before the history, so it has
    /// no use and no `last_used`, and is the only `unused` name, listed first;
    /// the parked `resting` and the uninstalled `ghost` get no row.
    /// Failure means the CLI and MCP would name the wrong skills as safe to
    /// park.
    #[test]
    fn a_thirty_day_report_counts_recent_uses_and_lists_idle_skills_first() {
        let fixture = fixture();
        let inventory = scan(&fixture.home);

        let report = SkillUsage::default().report(&fixture.home, &inventory, 30, now());

        assert_eq!(report.window.days, Some(30));
        assert!(!report.partial, "absent history is complete: {report:?}");
        let names: Vec<&str> = report.rows.iter().map(|r| r.skill.as_str()).collect();
        assert_eq!(names, ["idle", "gamma"], "{report:?}");
        assert_eq!(report.unused, ["idle"]);

        let gamma = row(&report, "gamma");
        assert_eq!(gamma.recent_uses, 2);
        assert_eq!(gamma.last_used.as_deref(), Some(days_ago(3).as_str()));
        assert_eq!(
            gamma.agents,
            BTreeMap::from([("claude-code".to_string(), 2)])
        );

        let idle = row(&report, "idle");
        assert_eq!(idle.recent_uses, 0);
        assert_eq!(idle.last_used, None);
        assert!(idle.agents.is_empty());
    }

    /// Flow: report the window from 25 to 10 days ago (`since`, `until`).
    /// Expectation: only `gamma`'s 20-day-old use counts; its 3-day-old use
    /// falls outside, and the report echoes both bounds.
    /// Failure means an agent asking about a past week gets uses from
    /// outside it.
    #[test]
    fn a_since_until_window_counts_only_uses_inside_it() {
        let fixture = fixture();
        let inventory = scan(&fixture.home);
        let since = now() - chrono::Duration::days(25);
        let until = now() - chrono::Duration::days(10);
        let filter = UsageFilter {
            since: Some(since),
            until: Some(until),
            ..UsageFilter::default()
        };

        let report =
            SkillUsage::default().report_filtered(&fixture.home, &inventory, 30, now(), &filter);

        assert_eq!(row(&report, "gamma").recent_uses, 1, "{report:?}");
        assert_eq!(row(&report, "idle").recent_uses, 0, "{report:?}");
        assert_eq!(report.unused, ["idle"]);
        assert_eq!(report.window.since, Some(since.to_rfc3339()));
        assert_eq!(report.window.until, Some(until.to_rfc3339()));
    }

    /// Flow: report the 30 days before a date 10 days ago (`until` only).
    /// Expectation: the window is days 40 to 10 back, cut at the 30-day
    /// history, so `gamma`'s 20-day-old use counts and its 3-day-old use and
    /// `idle`'s 45-day-old use do not.
    /// Failure means `until` alone still counts back from now, or a use
    /// before the history counts.
    #[test]
    fn an_until_without_since_counts_the_history_days_before_it() {
        let fixture = fixture();
        let inventory = scan(&fixture.home);
        let filter = UsageFilter {
            until: Some(now() - chrono::Duration::days(10)),
            ..UsageFilter::default()
        };

        let report =
            SkillUsage::default().report_filtered(&fixture.home, &inventory, 30, now(), &filter);

        assert_eq!(row(&report, "gamma").recent_uses, 1, "{report:?}");
        assert_eq!(row(&report, "idle").recent_uses, 0, "{report:?}");
    }

    /// Flow: report a 30-day window with `top` 1.
    /// Expectation: one row, `gamma` (2 uses), and no unused names.
    /// Failure means "my most used skill" still returns every installed
    /// skill.
    #[test]
    fn top_keeps_only_the_most_used_rows() {
        let fixture = fixture();
        let inventory = scan(&fixture.home);
        let filter = UsageFilter {
            top: Some(1),
            ..UsageFilter::default()
        };

        let report =
            SkillUsage::default().report_filtered(&fixture.home, &inventory, 30, now(), &filter);

        let names: Vec<&str> = report.rows.iter().map(|r| r.skill.as_str()).collect();
        assert_eq!(names, ["gamma"]);
        assert!(report.unused.is_empty());
    }

    /// A window that holds no time is refused; a real one passes.
    /// Failure means an empty window reports every skill as unused.
    #[test]
    fn an_empty_window_is_refused() {
        let now = parse_usage_time("2026-11-14").unwrap();
        let at = |text| Some(parse_usage_time(text).unwrap());
        let window = |since, until| UsageFilter {
            since,
            until,
            ..UsageFilter::default()
        };
        assert!(window(at("2026-11-01"), at("2026-10-20"))
            .checked_window(30, now)
            .is_err());
        assert!(window(at("2026-10-20"), at("2026-10-20"))
            .checked_window(30, now)
            .is_err());
        assert!(window(at("2026-11-15"), None)
            .checked_window(30, now)
            .is_err());
        assert!(window(at("2026-10-20"), at("2026-11-01"))
            .checked_window(30, now)
            .is_ok());
        assert!(window(None, at("2026-11-10"))
            .checked_window(7, now)
            .is_ok());
    }

    /// Flow: ask for more than the 30-day history, by `days`, by `since`, or
    /// by an `until` so old that `days` before it reach past the history.
    /// Expectation: 31 days (and `u32::MAX` days, without a panic), a `since`
    /// before 2026-10-15 (30 days before 2026-11-14), 7 days before
    /// 2026-10-20, and a window before the history's start hour on its first
    /// day are refused with the start named; 30 days and a `since` exactly at
    /// the start pass.
    /// Failure means a report counts a window whose older part has no
    /// history, and shows every skill used only then as unused.
    #[test]
    fn a_window_before_the_history_is_refused() {
        let now = parse_usage_time("2026-11-14").unwrap();
        let since = |text| UsageFilter {
            since: Some(parse_usage_time(text).unwrap()),
            ..UsageFilter::default()
        };
        let error = UsageFilter::default().checked_window(31, now).unwrap_err();
        assert!(error.contains("last 30 days"), "{error}");
        assert!(UsageFilter::default().checked_window(30, now).is_ok());
        let error = since("2026-10-14").checked_window(30, now).unwrap_err();
        assert!(error.contains("2026-10-15T00:00:00Z or later"), "{error}");
        assert!(since("2026-10-15").checked_window(30, now).is_ok());
        let old_until = UsageFilter {
            until: Some(parse_usage_time("2026-10-20").unwrap()),
            ..UsageFilter::default()
        };
        let error = old_until.checked_window(7, now).unwrap_err();
        assert!(error.contains("2026-10-15T00:00:00Z or later"), "{error}");
        assert!(UsageFilter::default()
            .checked_window(u32::MAX, now)
            .is_err());
        let earliest = UsageFilter {
            until: Some(DateTime::<Utc>::MIN_UTC),
            ..UsageFilter::default()
        };
        assert!(earliest.checked_window(1, now).is_err());
        // At noon the history starts at noon 30 days back; midnight that day is before it.
        let noon = parse_usage_time("2026-11-14T12:00:00Z").unwrap();
        let first_morning = UsageFilter {
            since: Some(parse_usage_time("2026-10-15").unwrap()),
            until: Some(parse_usage_time("2026-10-15T11:00:00Z").unwrap()),
            ..UsageFilter::default()
        };
        assert!(first_morning.checked_window(30, noon).is_err());
    }
    /// Flow: an agent works out "30 days ago" and calls `library` with it
    /// as `since` a few seconds later, when that start has slipped just
    /// before the rolling history; another asks for a start 10 minutes
    /// before the history.
    /// Expectation: the late start answers exactly what a start at the
    /// history start answers, with that start echoed; the 10-minute-older
    /// start is still refused with the history start named.
    /// Failure means agents that pass the start they were given get
    /// `invalid_request` instead of an answer.
    #[test]
    fn a_start_seconds_before_the_history_counts_from_the_history_start() {
        let fixture = fixture();
        let mut scope = RuntimeScope::live(
            fixture.home.clone(),
            fixture.home.join(".skill-studio/history"),
        );
        scope.projects = ProjectSelection::Explicit { paths: Vec::new() };
        let mut ports = crate::default_ports(
            fixture.home.join(".skill-studio/leases"),
            Arc::new(HarnessCatalog::builtin()),
        );
        let epoch_ms = u64::try_from(now().timestamp_millis()).unwrap();
        ports.clock = Arc::new(skill_studio_core::testing::FakeClock::at(epoch_ms));
        let rt = Runtime::new(&scope, ports).unwrap();
        let ctx = OpContext::uncancellable(CorrelationId("usage-window-tolerance".into()));
        let history = history_start(now());
        let library = |since| {
            let request = skill_studio_core::library::LibraryRequest {
                since: Some(since),
                ..Default::default()
            };
            library_report(&rt, &ctx, &request, None)
        };

        let exact = library(history).unwrap();
        let late = library(history - chrono::Duration::seconds(5)).unwrap();

        assert_eq!(
            serde_json::to_value(&late).unwrap(),
            serde_json::to_value(&exact).unwrap()
        );
        assert_eq!(late.window.since, Some(history.to_rfc3339()));
        let gamma = late.rows.iter().find(|row| row.name == "gamma").unwrap();
        assert_eq!(gamma.uses, 2, "{late:?}");
        let error = library(history - chrono::Duration::minutes(10)).unwrap_err();
        assert_eq!(error.code, skill_studio_core::ErrorCode::InvalidRequest);
        assert!(
            error.message.contains(&format!(
                "the window must start at {} or later",
                history.to_rfc3339_opts(chrono::SecondsFormat::Secs, true)
            )),
            "{error:?}"
        );
    }

    /// Flow: parse the window bounds a user types.
    /// Expectation: a bare date is the start of that day in UTC, an RFC 3339
    /// time keeps its instant, and other text is refused.
    /// Failure means `--since 2026-09-01` starts at the wrong time or bad
    /// input counts from the start of history.
    #[test]
    fn usage_times_parse_a_date_or_an_rfc3339_time() {
        assert_eq!(
            parse_usage_time("2026-09-01").unwrap().to_rfc3339(),
            "2026-09-01T00:00:00+00:00"
        );
        assert_eq!(
            parse_usage_time("2026-09-01T10:00:00+02:00")
                .unwrap()
                .to_rfc3339(),
            "2026-09-01T08:00:00+00:00"
        );
        assert!(parse_usage_time("last week").is_err());
    }

    /// Flow: seed from a desktop cache file, then report; separately, seed
    /// from a corrupt cache file.
    /// Expectation: both files are byte-for-byte unchanged afterwards and no
    /// `.corrupt` sibling appears; the report still counts the transcript.
    /// Failure means the CLI or MCP server wrote to the desktop app's cache.
    #[test]
    fn a_report_never_writes_the_desktop_cache() {
        let fixture = fixture();
        let inventory = scan(&fixture.home);
        let cache_dir = tempfile::tempdir().unwrap();

        let valid = cache_dir.path().join("skill-uses.json");
        SkillInvocationIndex::default().save(&valid).unwrap();
        let valid_before = fs::read(&valid).unwrap();
        let report =
            SkillUsage::load_read_only(Some(&valid)).report(&fixture.home, &inventory, 30, now());
        assert_eq!(row(&report, "gamma").recent_uses, 2);
        assert_eq!(fs::read(&valid).unwrap(), valid_before);

        let corrupt = cache_dir.path().join("corrupt.json");
        fs::write(&corrupt, b"{not json").unwrap();
        let report =
            SkillUsage::load_read_only(Some(&corrupt)).report(&fixture.home, &inventory, 30, now());
        assert_eq!(row(&report, "gamma").recent_uses, 2);
        assert_eq!(fs::read(&corrupt).unwrap(), b"{not json");
        assert!(!cache_dir.path().join("corrupt.json.corrupt").exists());
    }

    /// Flow: the desktop cache is from an older reader, as after an update
    /// before the app's next run; read the library twice.
    /// Expectation: the first read saves the history beside the desktop cache
    /// and leaves that one alone; the second starts from the saved file, so it
    /// has nothing new to save.
    /// Failure means each MCP read parses the whole history again, which took
    /// 23 to 56 seconds for a real user.
    #[test]
    fn a_library_read_saves_its_history_for_the_next_process() {
        let fixture = fixture();
        let mut scope = RuntimeScope::live(
            fixture.home.clone(),
            fixture.home.join(".skill-studio/history"),
        );
        scope.projects = ProjectSelection::Explicit { paths: Vec::new() };
        let rt = Runtime::new(
            &scope,
            crate::default_ports(
                fixture.home.join(".skill-studio/leases"),
                Arc::new(HarnessCatalog::builtin()),
            ),
        )
        .unwrap();
        let ctx = OpContext::uncancellable(CorrelationId("library-cache".into()));
        let cache_dir = tempfile::tempdir().unwrap();
        let desktop = cache_dir.path().join("skill-uses.json");
        let mut old = serde_json::to_value(SkillInvocationIndex::default()).unwrap();
        old["reader_version"] = 1.into();
        fs::write(&desktop, old.to_string()).unwrap();
        let desktop_before = fs::read(&desktop).unwrap();
        let read = || {
            library_report(
                &rt,
                &ctx,
                &skill_studio_core::library::LibraryRequest::default(),
                Some(&desktop),
            )
            .unwrap()
        };

        read();
        let saved = cli_usage_cache_path(&desktop);
        assert_eq!(fs::read(&desktop).unwrap(), desktop_before);
        let epoch = std::time::SystemTime::UNIX_EPOCH;
        fs::File::options()
            .write(true)
            .open(&saved)
            .unwrap()
            .set_times(fs::FileTimes::new().set_modified(epoch))
            .unwrap();

        read();
        assert_eq!(fs::metadata(&saved).unwrap().modified().unwrap(), epoch);
    }

    /// Flow: report once, append a new use to the transcript, report again
    /// with the same `SkillUsage`.
    /// Expectation: the second report sees the new use.
    /// Failure means the MCP server, which keeps one `SkillUsage` for its
    /// whole life, would serve stale counts.
    #[test]
    fn a_kept_index_picks_up_new_uses() {
        let fixture = fixture();
        let inventory = scan(&fixture.home);
        let mut usage = SkillUsage::default();
        assert_eq!(
            usage.report(&fixture.home, &inventory, 30, now()).unused,
            ["idle"]
        );

        let transcript = fixture.home.join(".claude/projects/-work/session.jsonl");
        let mut content = fs::read_to_string(&transcript).unwrap();
        content.push_str(&claude_skill_line("idle", &days_ago(1)));
        content.push('\n');
        fs::write(&transcript, content).unwrap();

        let report = usage.report(&fixture.home, &inventory, 30, now());
        assert!(report.unused.is_empty(), "{report:?}");
        assert_eq!(row(&report, "idle").recent_uses, 1);
    }
    #[test]
    fn window_counts_a_session_even_when_its_latest_load_is_outside_the_window() {
        let fixture = fixture();
        let records: Vec<_> = [60, 3, 1]
            .into_iter()
            .map(|days| {
                let mut record: serde_json::Value =
                    serde_json::from_str(&claude_skill_line("gamma", &days_ago(days))).unwrap();
                record["sessionId"] = "shared".into();
                record.to_string()
            })
            .collect();
        fs::write(
            fixture.home.join(".claude/projects/-work/session.jsonl"),
            records.join("\n") + "\n",
        )
        .unwrap();
        let inventory = scan(&fixture.home);
        let filter = UsageFilter {
            since: Some(now() - chrono::Duration::days(10)),
            until: Some(now() - chrono::Duration::days(2)),
            ..Default::default()
        };
        let report =
            SkillUsage::default().report_filtered(&fixture.home, &inventory, 30, now(), &filter);
        let gamma = row(&report, "gamma");
        assert_eq!(gamma.recent_uses, 1);
        assert_eq!(gamma.last_used.as_deref(), Some(days_ago(1).as_str()));
    }
    #[test]
    fn usage_counts_each_installed_skill_once_per_session_for_all_triggers() {
        let installed = BTreeSet::from(["write-tests".to_string()]);
        let uses: Vec<_> = [
            ("write-tests", "parent", SkillTrigger::Agent),
            ("plugin:write-tests", "parent", SkillTrigger::User),
            ("write-tests", "parent", SkillTrigger::FileRead),
            ("write-tests", "child", SkillTrigger::FileRead),
            ("removed", "child", SkillTrigger::Agent),
        ]
        .into_iter()
        .map(|(skill, session, trigger)| SkillInvocation {
            skill: skill.into(),
            session: Some("parent".into()),
            use_session: Some(session.into()),
            harness: "claude-code".into(),
            at: now(),
            project_path: None,
            trigger,
        })
        .collect();
        let counted = session_uses(&uses, &installed);
        assert_eq!(counted.len(), 2);
        assert_eq!(
            counted
                .iter()
                .filter(|u| u.use_session.as_deref() == Some("parent"))
                .count(),
            1
        );
    }
}
