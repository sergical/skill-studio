//! Per-skill use counts over a rolling window of days, shared by the CLI's
//! `usage` command and the MCP server's `skill_usage` tool so both answer
//! "which skills did I not use?" the same way. Every window sits inside the
//! last [`HISTORY_DAYS`] days: older history is not counted.
//!
//! The desktop app owns the use cache (`skill-uses.json` in its app data
//! folder). This module only ever reads it. [`SkillUsage::open`] starts from
//! the CLI and MCP cache beside it, or from this one when there is none, so a
//! refresh re-reads only what changed, and saves each refresh to the first.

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
use skill_studio_core::project_repo::live_worktrees;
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
    /// Uses in the window, by project, a worktree as its repository, for the schema 2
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
    /// Projects by path, or all when empty. A repository also selects the uses
    /// in its worktrees; a worktree selects its own.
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

    /// Starts from the CLI and MCP cache beside `desktop_cache`, or from
    /// `desktop_cache` when this version cannot read the first, and saves each
    /// refresh to the first, so the next read in any process parses only what
    /// changed. The desktop app reads less history, so its cache is the second
    /// choice even when it is newer. Without a `desktop_cache` (another home)
    /// this neither loads nor saves.
    pub fn open(desktop_cache: Option<&Path>) -> Self {
        let Some(desktop) = desktop_cache else {
            return Self::default();
        };
        let own = cli_usage_cache_path(desktop);
        let index = [own.as_path(), desktop]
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
    fn save_refresh(&self) {
        if let Some(Err(error)) = self.save_to.as_deref().map(|path| self.save_cache(path)) {
            eprintln!("Could not save usage cache: {error}");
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

    /// The folders whose sessions belong to the selected projects: each project,
    /// and the worktrees that count as it.
    pub(crate) fn session_folders(&self, home: &Path, selection: &UsageFilter) -> Vec<PathBuf> {
        let repos = self.index.project_repos(home, &selection.projects);
        let mut folders = Vec::new();
        for project in &selection.projects {
            // Rebuilt from its parts so `/work/` reads the same folder as `/work`.
            let project: PathBuf = project.components().collect();
            folders.extend(repos.worktrees_of(&project));
            folders.extend(live_worktrees(&RealFs::new(), &project));
            folders.push(project);
        }
        folders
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
        let known = [&inventory.projects[..], &selection.projects].concat();
        let repos = self.index.project_repos(home, &known);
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
                            u.project_path.as_deref().is_some_and(|recorded| {
                                Path::new(recorded) == p
                                    || Path::new(repos.project_of(recorded)) == p
                            })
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
            if let Some(folder) = &use_.project_path {
                let project = repos.project_of(folder).to_owned();
                *tally.projects.entry(project).or_insert(0) += 1;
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
    use skill_studio_core::skill_uses::SkillUseFilter;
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

    /// The owner saw one repository as 40 and more projects, one per agent worktree.
    #[test]
    fn uses_in_worktrees_count_for_their_repository_also_after_the_worktree_is_gone() {
        let fixture = fixture();
        let home = &fixture.home;
        let repo = home.join("src/app");
        let of_worktree = repo.join(".git/worktrees/live");
        let places = home.join(".t3/worktrees/app");
        let (live, gone) = (places.join("t3-live"), places.join("t3-gone"));
        fs::create_dir_all(&of_worktree).unwrap();
        fs::create_dir_all(&live).unwrap();
        fs::write(of_worktree.join("commondir"), "../..\n").unwrap();
        fs::write(
            of_worktree.join("gitdir"),
            live.join(".git").display().to_string(),
        )
        .unwrap();
        fs::write(
            live.join(".git"),
            format!("gitdir: {}\n", of_worktree.display()),
        )
        .unwrap();
        let transcripts = home.join(".claude/projects/app");
        fs::create_dir_all(&transcripts).unwrap();
        // Only worktrees of `lib` used a skill, and all of them are gone.
        let lib = home.join("src/lib");
        fs::create_dir_all(lib.join(".git")).unwrap();
        let of_lib = home.join(".t3/worktrees/lib/t3-old");
        for (day, folder) in [(1, &repo), (2, &live), (4, &gone), (5, &of_lib)] {
            let line = claude_skill_line("gamma", &days_ago(day));
            let line = line.replace("/work", folder.to_str().unwrap());
            fs::write(
                transcripts.join(format!("{day}.jsonl")),
                format!("{line}\n"),
            )
            .unwrap();
        }

        let mut usage = SkillUsage::load_read_only(None);
        for (project, uses) in [(&repo, 3), (&lib, 1)] {
            let only = UsageFilter {
                projects: vec![project.clone()],
                ..UsageFilter::default()
            };
            let report = usage.report_filtered(home, &scan(home), 30, now(), &only);
            let projects = BTreeMap::from([(project.display().to_string(), uses)]);
            assert_eq!(row(&report, "gamma").projects, projects);
        }

        // Activity counts projects from the hourly uses; `scan` adds one in `/work`.
        let repos = usage.index.project_repos(home, &[&lib]);
        let filter = SkillUseFilter {
            known_skills: &BTreeSet::from(["gamma".to_owned()]),
            sources: &DiscoverySources::default(),
            repos: &repos,
        };
        let activity = usage.index.stats_at(now(), &filter);
        let projects: BTreeSet<_> = activity[0]
            .by_hour
            .iter()
            .filter_map(|use_| use_.project_path.as_deref().map(Path::new))
            .collect();
        assert_eq!(
            projects,
            BTreeSet::from([&*lib, &*repo, Path::new("/work")])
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
}
