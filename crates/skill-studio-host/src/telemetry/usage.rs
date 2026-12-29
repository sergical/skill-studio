//! Anonymous usage counts: whether Skill Studio was used this week, which jobs
//! were done with it, and which agents are on the Mac.
//!
//! A count never carries an ID. This Mac remembers the week it was first used
//! and sends only how many weeks ago that was, so counts from two weeks cannot
//! be joined to one Mac. The state is in `<data_root>/usage.json`, not in
//! `~/.agents/skill-studio.json`, which people sync between Macs.

use std::collections::{BTreeMap, BTreeSet};
use std::io::{self, IsTerminal as _};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicI64, Ordering};
use std::sync::OnceLock;

use chrono::{DateTime, Datelike, Utc};
use sentry::metrics;
use serde::{Deserialize, Serialize};
use skill_studio_core::harness::{builtin_adapters, HarnessAdapter};
use skill_studio_core::identity::AgentId;
use skill_studio_core::ops::Operation;
use skill_studio_core::ports::{OpOutcome, OpRecord};

use super::{CommandSpan, Hub, Surface, Trigger, PROCESS};

const STATE_FILE: &str = "usage.json";

/// The last week this process counted, so a busy MCP server or app reads the
/// state file once a week and not on every call.
static COUNTED_WEEK: AtomicI64 = AtomicI64::new(i64::MIN);

/// Where the state is. Set once the person has been told about usage counts;
/// until then nothing is counted.
static DATA_ROOT: OnceLock<PathBuf> = OnceLock::new();

/// The agent this MCP server answers.
static MCP_AGENT: OnceLock<&'static str> = OnceLock::new();

#[derive(Debug, Default, Serialize, Deserialize)]
struct UsageState {
    /// The day this Mac was first used, in days since the year 1.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    first_day: Option<i64>,
    /// The last week each surface was counted.
    #[serde(default)]
    active: BTreeMap<String, i64>,
    /// The jobs that worked at least once on this Mac.
    #[serde(default)]
    jobs_done: BTreeSet<String>,
    /// This Mac belongs to someone who works on Skill Studio.
    #[serde(default)]
    internal: bool,
    #[serde(flatten)]
    unknown: serde_json::Map<String, serde_json::Value>,
}

/// What one `week_active` count says.
#[derive(Debug, PartialEq, Eq)]
struct WeekActive {
    weeks_since_first_use: &'static str,
    /// No other surface was counted this week, so adding up these counts
    /// gives active Macs and not active surfaces.
    first_this_week: bool,
    internal: bool,
}

/// Counts this surface as used this week, at most once a week, and lets later
/// jobs be counted. Call it only after a person or an agent did something: an
/// app left open, or an MCP server that an agent started and never called, is
/// not use. `told` says whether the person was told about these counts. It is
/// not asked again after a yes, so it may read a file.
pub fn record_active(data_root: &Path, told: impl FnOnce() -> bool) {
    let now = Utc::now();
    if COUNTED_WEEK.load(Ordering::Relaxed) == week_of(now) {
        return;
    }
    let Some(surface) = sending_surface() else {
        return;
    };
    if DATA_ROOT.get().is_none() {
        if is_temporary(data_root) || !told() {
            return;
        }
        let _ = DATA_ROOT.set(data_root.to_owned());
    }
    COUNTED_WEEK.store(week_of(now), Ordering::Relaxed);
    // The week is saved before the count is sent. A count can be lost, but one
    // Mac is never counted twice.
    let Ok(Some(count)) = mark_active(data_root, surface, now) else {
        return;
    };
    in_own_trace(|| {
        metrics::counter("skill_studio.usage.week_active", 1)
            .attribute("surface", surface.as_str())
            .attribute("weeks_since_first_use", count.weeks_since_first_use)
            .attribute("first_this_week", count.first_this_week)
            .attribute("internal", count.internal)
            .capture();
    });
    if count.first_this_week {
        record_agents(count.internal);
    }
}

/// Counts each agent this Mac has, once a week. One count per agent, each in
/// its own trace, so the set of agents on one Mac is never sent.
fn record_agents(internal: bool) {
    let Some(home) = std::env::home_dir() else {
        return;
    };
    for agent in agents_in(&home) {
        in_own_trace(|| {
            metrics::counter("skill_studio.usage.agent_found", 1)
                .attribute("agent", agent.as_str().to_owned())
                .attribute("internal", internal)
                .capture();
        });
    }
}

/// The agents with settings or sessions in `home`. It runs no program, so it
/// misses an agent that was installed and never opened.
fn agents_in(home: &Path) -> impl Iterator<Item = AgentId> + '_ {
    builtin_adapters()
        .filter(|agent| {
            [agent.config_relative_path(), agent.used_relative_path()]
                .into_iter()
                .flatten()
                .any(|path| home.join(path).exists())
        })
        .map(HarnessAdapter::id)
}

/// Counts a finished operation when it is a job a person would name. A dry run
/// has no telemetry port, so it never gets here.
pub(super) fn record_job(record: &OpRecord) {
    let Some((job, ok)) = job(record) else {
        return;
    };
    let (Some(data_root), Some(surface)) = (DATA_ROOT.get(), sending_surface()) else {
        return;
    };
    let Ok(count) = mark_job(data_root, job, ok, Utc::now()) else {
        return;
    };
    let caller = caller(surface);
    in_own_trace(|| {
        metrics::counter("skill_studio.usage.job", 1)
            .attribute("surface", surface.as_str())
            .attribute("caller", caller)
            .attribute("job", job)
            .attribute("result", if ok { "ok" } else { "error" })
            .attribute("weeks_since_first_use", count.weeks_since_first_use)
            .attribute("internal", count.internal)
            .capture();
    });
    let Some(days_since_first_use) = count.first_after else {
        return;
    };
    in_own_trace(|| {
        metrics::counter("skill_studio.usage.first_job", 1)
            .attribute("surface", surface.as_str())
            .attribute("caller", caller)
            .attribute("job", job)
            .attribute("days_since_first_use", days_since_first_use)
            .attribute("internal", count.internal)
            .capture();
    });
}

/// Which surface this process is, when it may send now.
fn sending_surface() -> Option<Surface> {
    let (surface, consent) = PROCESS.get()?;
    (Hub::current().client().is_some() && consent.enabled()).then_some(*surface)
}

/// Its own trace, so no query joins a count to the command that caused it or
/// to another count.
fn in_own_trace(send: impl FnOnce()) {
    CommandSpan::start(Trigger::User, None).enter(send);
}

/// The job an operation did, and whether it worked. A pack or a batch answers
/// `Ok` also when it only made a plan or when every skill in it failed, so it
/// counts by the skills it tried to change.
fn job(record: &OpRecord) -> Option<(&'static str, bool)> {
    let ok = matches!(record.outcome, OpOutcome::Ok);
    let batch = |job| {
        let mut tried = record
            .nested
            .iter()
            .filter(|nested| {
                matches!(
                    nested.operation,
                    Operation::Install
                        | Operation::Update
                        | Operation::PullUpstream
                        | Operation::Remove
                )
            })
            .map(|nested| matches!(nested.outcome, OpOutcome::Ok))
            .peekable();
        tried.peek()?;
        Some((job, tried.any(|worked| worked)))
    };
    match record.operation {
        Operation::Install => Some(("install", ok)),
        Operation::PackAdd => batch("install"),
        Operation::Update | Operation::PullUpstream => Some(("update", ok)),
        Operation::UpdateAll | Operation::PackUpdate => batch("update"),
        Operation::Park => Some(("park", ok)),
        Operation::Unpark => Some(("unpark", ok)),
        Operation::TurnOffForAgent => Some(("turn_off", ok)),
        Operation::TurnOnForAgent => Some(("turn_on", ok)),
        Operation::Remove => Some(("remove", ok)),
        Operation::PackRemove => batch("remove"),
        Operation::FixSkill | Operation::ApplyFrontmatterRepair => Some(("fix", ok)),
        Operation::RestoreEvent => Some(("undo", ok)),
        Operation::Fork => Some(("fork", ok)),
        _ => None,
    }
}

/// Who asked: a person, a script, or an agent from a fixed list.
fn caller(surface: Surface) -> &'static str {
    match surface {
        Surface::Desktop => "person",
        Surface::Mcp => MCP_AGENT.get().copied().unwrap_or("other-agent"),
        Surface::Cli => cli_caller(
            |variable| std::env::var_os(variable).is_some(),
            io::stdin().is_terminal(),
        ),
    }
}

/// `is_set` answers whether an environment variable is set.
fn cli_caller(is_set: impl Fn(&str) -> bool, at_terminal: bool) -> &'static str {
    [
        ("CLAUDECODE", "claude-code"),
        ("CODEX_THREAD_ID", "codex"),
        ("CODEX_SANDBOX", "codex"),
        ("CURSOR_AGENT", "cursor"),
        ("GEMINI_CLI", "gemini"),
        ("OPENCODE", "opencode"),
        ("PI_CODING_AGENT", "pi"),
        ("AI_AGENT", "other-agent"),
    ]
    .into_iter()
    .find_map(|(variable, agent)| is_set(variable).then_some(agent))
    .unwrap_or(if at_terminal { "person" } else { "script" })
}

/// Says which agent this MCP server answers, from the name its client gave.
/// The name itself is free text and is never sent.
pub fn set_mcp_client(client_name: &str) {
    let _ = MCP_AGENT.set(mcp_agent(client_name));
}

fn mcp_agent(client_name: &str) -> &'static str {
    let name = client_name.to_ascii_lowercase();
    [
        ("claude-code", "claude-code"),
        ("claude", "claude"),
        ("codex", "codex"),
        ("cursor", "cursor"),
        ("gemini", "gemini"),
        ("opencode", "opencode"),
        ("grok", "grok"),
        ("visual studio code", "vscode"),
    ]
    .into_iter()
    .find_map(|(part, agent)| name.contains(part).then_some(agent))
    .unwrap_or("other-agent")
}

/// Marks this Mac's counts as coming from someone who works on Skill Studio.
pub fn mark_internal(data_root: &Path) -> io::Result<()> {
    update_state(data_root, |state| state.internal = true)
}

/// `None` when this surface was already counted this week.
fn mark_active(
    data_root: &Path,
    surface: Surface,
    now: DateTime<Utc>,
) -> io::Result<Option<WeekActive>> {
    let week = week_of(now);
    let counted = |state: &UsageState| state.active.get(surface.as_str()) == Some(&week);
    // Most CLI runs end here, without the lock or a write.
    if counted(&read_state(data_root)?) {
        return Ok(None);
    }
    update_state(data_root, |state| {
        if counted(state) {
            return None;
        }
        let first_this_week = !state.active.values().any(|active| *active == week);
        let first_day = first_day(state, data_root, now);
        state.active.insert(surface.as_str().to_owned(), week);
        Some(WeekActive {
            weeks_since_first_use: week_range(week - week_of_day(first_day)),
            first_this_week,
            internal: state.internal,
        })
    })
}

/// What the counts of one finished job say about this Mac.
#[derive(Debug, PartialEq, Eq)]
struct JobCount {
    weeks_since_first_use: &'static str,
    /// Days from the first use to this job, when it worked here for the first
    /// time.
    first_after: Option<&'static str>,
    internal: bool,
}

fn mark_job(data_root: &Path, job: &str, ok: bool, now: DateTime<Utc>) -> io::Result<JobCount> {
    let count = |state: &UsageState, first: bool| {
        let first_day = state.first_day.unwrap_or_else(|| day_of(now));
        JobCount {
            weeks_since_first_use: week_range(week_of(now) - week_of_day(first_day)),
            first_after: first.then(|| day_range(day_of(now) - first_day)),
            internal: state.internal,
        }
    };
    let state = read_state(data_root)?;
    if !ok || state.jobs_done.contains(job) {
        return Ok(count(&state, false));
    }
    update_state(data_root, |state| {
        first_day(state, data_root, now);
        let first = state.jobs_done.insert(job.to_owned());
        count(state, first)
    })
}

/// People who used Skill Studio before it counted anything started when the
/// data folder was made, not with the first count.
fn first_day(state: &mut UsageState, data_root: &Path, now: DateTime<Utc>) -> i64 {
    *state.first_day.get_or_insert_with(|| {
        std::fs::metadata(data_root)
            .and_then(|folder| folder.created())
            .map_or_else(|_| day_of(now), |created| day_of(created.into()))
    })
}

/// Reads, changes and saves the state under a lock the app, the CLI and the
/// MCP server share.
fn update_state<T>(data_root: &Path, change: impl FnOnce(&mut UsageState) -> T) -> io::Result<T> {
    std::fs::create_dir_all(data_root)?;
    let lock = std::fs::File::create(data_root.join("usage.lock"))?;
    lock.lock()?;
    let mut state = read_state(data_root)?;
    let answer = change(&mut state);
    let temporary = data_root.join(format!("{STATE_FILE}.tmp"));
    std::fs::write(&temporary, serde_json::to_vec(&state)?)?;
    std::fs::rename(&temporary, data_root.join(STATE_FILE))?;
    Ok(answer)
}

/// A missing file is a Mac that was never counted. A file that cannot be read
/// is an error, so nothing is sent from a guess.
fn read_state(data_root: &Path) -> io::Result<UsageState> {
    match std::fs::read(data_root.join(STATE_FILE)) {
        Ok(bytes) => Ok(serde_json::from_slice(&bytes)?),
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(UsageState::default()),
        Err(error) => Err(error),
    }
}

/// Days since the year 1, in UTC. Day 1 was a Monday.
fn day_of(time: DateTime<Utc>) -> i64 {
    i64::from(time.num_days_from_ce())
}

fn week_of(time: DateTime<Utc>) -> i64 {
    week_of_day(day_of(time))
}

/// Weeks since the year 1, starting on Monday.
fn week_of_day(day: i64) -> i64 {
    (day - 1).div_euclid(7)
}

fn week_range(weeks: i64) -> &'static str {
    match weeks {
        ..=0 => "0",
        1 => "1",
        2 => "2",
        3 => "3",
        4..=7 => "4-7",
        _ => "8+",
    }
}

fn day_range(days: i64) -> &'static str {
    match days {
        ..=0 => "0",
        1..=6 => "1-6",
        7..=27 => "7-27",
        _ => "28+",
    }
}

/// A test or an agent's throwaway home. It is a new Mac each time it runs.
fn is_temporary(data_root: &Path) -> bool {
    data_root.starts_with(std::env::temp_dir())
        || [
            "/tmp",
            "/private/tmp",
            "/var/folders",
            "/private/var/folders",
        ]
        .iter()
        .any(|folder| data_root.starts_with(folder))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn day(text: &str) -> DateTime<Utc> {
        format!("{text}T12:00:00Z").parse().unwrap()
    }

    #[test]
    fn a_week_is_counted_once_per_surface_and_says_how_long_ago_the_mac_started() {
        let root = tempfile::tempdir().unwrap();
        let root = root.path();
        let count = |surface, date| mark_active(root, surface, day(date)).unwrap();
        // The folder was made just now, so every date below is after it.
        update_state(root, |state| {
            state.first_day = Some(day_of(day("2027-01-06")));
        })
        .unwrap();

        let first = count(Surface::Cli, "2027-01-04").unwrap();
        assert_eq!(first.weeks_since_first_use, "0");
        assert!(first.first_this_week);
        // Sunday of the same week.
        assert_eq!(count(Surface::Cli, "2027-01-10"), None);
        assert!(!count(Surface::Mcp, "2027-01-10").unwrap().first_this_week);

        mark_internal(root).unwrap();
        let next = count(Surface::Mcp, "2027-01-11").unwrap();
        assert_eq!(next.weeks_since_first_use, "1");
        assert!(next.first_this_week && next.internal);
        assert_eq!(
            count(Surface::Cli, "2027-02-08")
                .unwrap()
                .weeks_since_first_use,
            "4-7"
        );
    }

    #[test]
    fn a_job_is_first_once_and_only_after_it_worked() {
        let root = tempfile::tempdir().unwrap();
        let root = root.path();
        let count = |ok, date| mark_job(root, "install", ok, day(date)).unwrap();
        update_state(root, |state| {
            state.first_day = Some(day_of(day("2027-01-04")));
        })
        .unwrap();

        assert_eq!(count(false, "2027-01-05").first_after, None);
        assert_eq!(count(true, "2027-01-12").first_after, Some("7-27"));
        let again = count(true, "2027-01-13");
        assert_eq!(again.first_after, None);
        assert_eq!(again.weeks_since_first_use, "1");
    }

    fn record(operation: Operation, nested: &[(Operation, bool)]) -> OpRecord {
        let timing = || skill_studio_core::timing::OpTiming {
            op: String::new(),
            elapsed_ms: 0,
            steps: Vec::new(),
        };
        OpRecord {
            operation,
            correlation_id: skill_studio_core::identity::CorrelationId("test".into()),
            outcome: OpOutcome::Ok,
            timing: timing(),
            nested: nested
                .iter()
                .map(|(operation, ok)| skill_studio_core::ports::NestedOp {
                    operation: *operation,
                    outcome: if *ok {
                        OpOutcome::Ok
                    } else {
                        OpOutcome::Err {
                            code: skill_studio_core::error::ErrorCode::Incomplete,
                            io_cause: None,
                        }
                    },
                    timing: timing(),
                    depth: 1,
                    offset_ms: 0,
                })
                .collect(),
            scanned_skill_counts: Vec::new(),
        }
    }

    #[test]
    fn a_pack_counts_as_one_job_and_only_when_it_tried_to_change_a_skill() {
        use Operation::{Install, PackAdd, RestoreEvent, Scan, UpdateAll};
        let pack = |nested| job(&record(PackAdd, nested));
        assert_eq!(pack(&[(Scan, true)]), None, "a plan");
        assert_eq!(
            pack(&[(Install, false), (Install, true)]),
            Some(("install", true))
        );
        assert_eq!(
            job(&record(UpdateAll, &[(Operation::Update, false)])),
            Some(("update", false)),
            "the batch answers Ok when every skill failed"
        );
        assert_eq!(
            job(&record(RestoreEvent, &[(Install, true)])),
            Some(("undo", true))
        );
        assert_eq!(job(&record(Scan, &[])), None);
    }

    #[test]
    fn an_agent_is_told_apart_from_a_person_and_its_own_name_is_never_sent() {
        let run = |set: &'static str, at_terminal| cli_caller(|name| name == set, at_terminal);
        assert_eq!(run("CLAUDECODE", true), "claude-code");
        assert_eq!(run("", true), "person");
        assert_eq!(run("", false), "script");
        assert_eq!(mcp_agent("codex-mcp-client"), "codex");
        assert_eq!(mcp_agent("Acme internal bot"), "other-agent");
    }

    #[test]
    fn an_unreadable_state_file_sends_nothing_and_is_left_alone() {
        let root = tempfile::tempdir().unwrap();
        let path = root.path().join(STATE_FILE);
        std::fs::write(&path, "not json").unwrap();
        assert!(mark_active(root.path(), Surface::Cli, day("2027-01-04")).is_err());
        assert_eq!(std::fs::read_to_string(&path).unwrap(), "not json");
    }
}
