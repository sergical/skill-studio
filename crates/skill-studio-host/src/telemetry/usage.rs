//! Anonymous usage counts: whether Skill Studio was used this week, which of
//! its features, and which agents are on the Mac.
//!
//! A count never carries an ID. This Mac remembers the week it was first used
//! and sends only how many weeks ago that was, so counts from two weeks cannot
//! be joined to one Mac. The state is in `<data_root>/usage.json`, not in
//! `~/.agents/skill-studio.json`, which people sync between Macs.

use std::collections::BTreeMap;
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
    /// The last week each feature was counted, by feature, surface and caller.
    #[serde(default)]
    features: BTreeMap<String, i64>,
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
/// features be counted. Call it only after a person or an agent did something: an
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

/// Counts each agent this Mac has, once a week. One count per agent and no
/// list: they travel in one request, but nothing stored with them joins them.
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
/// can miss an agent that was installed and never opened.
fn agents_in(home: &Path) -> impl Iterator<Item = AgentId> + '_ {
    builtin_adapters()
        .filter(|agent| {
            [agent.config_relative_path(), agent.used_relative_path()]
                .into_iter()
                .flatten()
                .any(|path| agent_folder(home, path).exists())
        })
        .map(HarnessAdapter::id)
}

/// Where a path of an agent is on this Mac. Each agent has an environment
/// variable that moves its folder, such as `CODEX_HOME`.
fn agent_folder(home: &Path, relative: &str) -> PathBuf {
    let path = Path::new(relative);
    let under = |prefix| path.strip_prefix(prefix).ok();
    if let Some(rest) = under(".codex") {
        crate::discovery::codex_home(home).join(rest)
    } else if let Some(rest) = under(".config/opencode") {
        crate::discovery::opencode_config_dir(home).join(rest)
    } else if let Some(rest) = under(".local/share/opencode") {
        crate::opencode_db::opencode_data_dir(home).join(rest)
    } else {
        crate::discovery::agent_path(home, relative)
    }
}

/// Counts the feature a finished operation belongs to. A dry run has no
/// telemetry port, so it never gets here. The MCP server counts its calls with
/// [`record_feature_used`] instead: one call can run operations of another
/// name, such as an unpark to undo a park.
pub(super) fn record_operation(record: &OpRecord) {
    if worked(record) && sending_surface() != Some(Surface::Mcp) {
        record_feature_used(record.operation);
    }
}

/// Counts that the feature of this operation was used, at most once a week for
/// each surface and caller. How often it was used is not sent: a batch, a retry
/// or an agent in a loop would count for more than a person.
pub fn record_feature_used(operation: Operation) {
    let (Some(feature), Some(data_root), Some(surface)) =
        (feature(operation), DATA_ROOT.get(), sending_surface())
    else {
        return;
    };
    let caller = caller(surface);
    let Ok(Some(count)) = mark_feature(data_root, feature, surface, caller, Utc::now()) else {
        return;
    };
    in_own_trace(|| {
        metrics::counter("skill_studio.usage.feature_used", 1)
            .attribute("feature", feature)
            .attribute("surface", surface.as_str())
            .attribute("caller", caller)
            .attribute("first_use", count.first_use)
            .attribute("weeks_since_first_use", count.weeks_since_first_use)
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

/// Whether an operation did something. A pack or an update of all skills also
/// answers `Ok` when it only made a plan or when every skill in it failed, so
/// it needs a skill it changed.
fn worked(record: &OpRecord) -> bool {
    use Operation::{
        Install, PackAdd, PackRemove, PackUpdate, PullUpstream, Remove, Update, UpdateAll,
    };
    if !matches!(record.outcome, OpOutcome::Ok) {
        return false;
    }
    !matches!(
        record.operation,
        PackAdd | PackRemove | PackUpdate | UpdateAll
    ) || record.nested.iter().any(|nested| {
        matches!(nested.operation, Install | Update | PullUpstream | Remove)
            && matches!(nested.outcome, OpOutcome::Ok)
    })
}

/// The feature a person would name for an operation that changes skills.
fn feature(operation: Operation) -> Option<&'static str> {
    match operation {
        Operation::Install | Operation::PackAdd => Some("install"),
        Operation::Update
        | Operation::PullUpstream
        | Operation::UpdateAll
        | Operation::PackUpdate => Some("update"),
        Operation::Park => Some("park"),
        Operation::Unpark => Some("unpark"),
        Operation::TurnOffForAgent => Some("turn_off"),
        Operation::TurnOnForAgent => Some("turn_on"),
        Operation::Remove | Operation::PackRemove => Some("remove"),
        Operation::FixSkill | Operation::ApplyFrontmatterRepair => Some("fix"),
        Operation::RestoreEvent => Some("undo"),
        Operation::Fork => Some("fork"),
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

/// What one `feature_used` count says about this Mac.
#[derive(Debug, PartialEq, Eq)]
struct FeatureUsed {
    /// This feature was never counted on this Mac before.
    first_use: bool,
    weeks_since_first_use: &'static str,
    internal: bool,
}

/// `None` when this caller's use was already counted this week.
fn mark_feature(
    data_root: &Path,
    feature: &str,
    surface: Surface,
    caller: &str,
    now: DateTime<Utc>,
) -> io::Result<Option<FeatureUsed>> {
    let week = week_of(now);
    let of_feature = format!("{feature}/");
    let key = format!("{of_feature}{}/{caller}", surface.as_str());
    let counted = |state: &UsageState| state.features.get(&key) == Some(&week);
    if counted(&read_state(data_root)?) {
        return Ok(None);
    }
    update_state(data_root, |state| {
        if counted(state) {
            return None;
        }
        let first_use = !state
            .features
            .keys()
            .any(|key| key.starts_with(&of_feature));
        let first_day = first_day(state, data_root, now);
        state.features.insert(key.clone(), week);
        Some(FeatureUsed {
            first_use,
            weeks_since_first_use: week_range(week - week_of_day(first_day)),
            internal: state.internal,
        })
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
    fn a_feature_counts_once_a_week_for_each_caller_and_is_first_once() {
        let root = tempfile::tempdir().unwrap();
        let root = root.path();
        let count = |caller, date| {
            mark_feature(root, "turn_off", Surface::Cli, caller, day(date))
                .unwrap()
                .map(|count| (count.first_use, count.weeks_since_first_use))
        };
        update_state(root, |state| {
            state.first_day = Some(day_of(day("2027-01-04")));
        })
        .unwrap();

        assert_eq!(count("person", "2027-01-05"), Some((true, "0")));
        assert_eq!(count("person", "2027-01-10"), None, "the same week");
        assert_eq!(count("codex", "2027-01-10"), Some((false, "0")));
        assert_eq!(count("person", "2027-01-11"), Some((false, "1")));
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
    fn a_pack_counts_only_when_it_changed_a_skill() {
        use Operation::{Install, PackAdd, Scan, Update, UpdateAll};
        let pack = |nested| worked(&record(PackAdd, nested));
        assert!(!pack(&[(Scan, true)]), "a plan");
        assert!(pack(&[(Install, false), (Install, true)]));
        assert!(
            !worked(&record(UpdateAll, &[(Update, false)])),
            "the batch answers Ok when every skill failed"
        );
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
