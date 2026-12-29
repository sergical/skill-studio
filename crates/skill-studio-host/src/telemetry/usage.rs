//! Anonymous usage counts: whether Skill Studio was used this week.
//!
//! A count never carries an ID. This Mac remembers the week it was first used
//! and sends only how many weeks ago that was, so counts from two weeks cannot
//! be joined to one Mac. The state is in `<data_root>/usage.json`, not in
//! `~/.agents/skill-studio.json`, which people sync between Macs.

use std::collections::BTreeMap;
use std::io;
use std::path::Path;
use std::sync::atomic::{AtomicI64, Ordering};

use chrono::{DateTime, Datelike, Utc};
use sentry::metrics;
use serde::{Deserialize, Serialize};

use super::{CommandSpan, Hub, Surface, Trigger, PROCESS};

const STATE_FILE: &str = "usage.json";

/// The last week this process counted, so a busy MCP server or app reads the
/// state file once a week and not on every call.
static COUNTED_WEEK: AtomicI64 = AtomicI64::new(i64::MIN);

#[derive(Debug, Default, Serialize, Deserialize)]
struct UsageState {
    /// The day this Mac was first used, in days since the year 1.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    first_day: Option<i64>,
    /// The last week each surface was counted.
    #[serde(default)]
    active: BTreeMap<String, i64>,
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

/// Counts this surface as used this week, at most once a week. Call it only
/// after a person or an agent did something: an app left open, or an MCP
/// server that an agent started and never called, is not use. `told` says
/// whether the person was told about these counts; it is asked only while this
/// week is uncounted, so it may read a file.
pub fn record_active(data_root: &Path, told: impl FnOnce() -> bool) {
    let Some((surface, consent)) = PROCESS.get() else {
        return;
    };
    let now = Utc::now();
    if COUNTED_WEEK.load(Ordering::Relaxed) == week_of(now)
        || Hub::current().client().is_none()
        || !consent.enabled()
        || is_temporary(data_root)
        || !told()
    {
        return;
    }
    COUNTED_WEEK.store(week_of(now), Ordering::Relaxed);
    // The week is saved before the count is sent. A count can be lost, but one
    // Mac is never counted twice.
    let Ok(Some(count)) = mark_active(data_root, *surface, now) else {
        return;
    };
    // Its own trace, so no query joins the count to the command that caused it.
    CommandSpan::start(Trigger::User, None).enter(|| {
        metrics::counter("skill_studio.usage.week_active", 1)
            .attribute("surface", surface.as_str())
            .attribute("weeks_since_first_use", count.weeks_since_first_use)
            .attribute("first_this_week", count.first_this_week)
            .attribute("internal", count.internal)
            .capture();
    });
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
        // People who used Skill Studio before it counted anything started when
        // the data folder was made, not with the first count.
        let first_day = *state.first_day.get_or_insert_with(|| {
            std::fs::metadata(data_root)
                .and_then(|folder| folder.created())
                .map_or_else(|_| day_of(now), |created| day_of(created.into()))
        });
        state.active.insert(surface.as_str().to_owned(), week);
        Some(WeekActive {
            weeks_since_first_use: week_range(week - week_of_day(first_day)),
            first_this_week,
            internal: state.internal,
        })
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
    fn an_unreadable_state_file_sends_nothing_and_is_left_alone() {
        let root = tempfile::tempdir().unwrap();
        let path = root.path().join(STATE_FILE);
        std::fs::write(&path, "not json").unwrap();
        assert!(mark_active(root.path(), Surface::Cli, day("2027-01-04")).is_err());
        assert_eq!(std::fs::read_to_string(&path).unwrap(), "not json");
    }
}
