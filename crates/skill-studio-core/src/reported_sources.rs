//! The sources reported for malware, and the checks that stop an install or
//! an update from one of them.
//!
//! The list is the file the catalog proxy reads
//! (`apps/server/src/blocked-sources.json`), built into this crate. The check
//! therefore uses no network: it cannot slow or fail an add, and an offline
//! add behaves as an online one. New entries reach users with a release.

use std::collections::HashSet;
use std::sync::LazyLock;

use crate::dto::Inventory;
use crate::error::{CoreError, ErrorCode};
use crate::identity::RootScope;

/// Always on the list and nobody's: `.example` cannot be registered
/// (RFC 2606). It shows the warning without naming a real account.
pub const EXAMPLE_REPORTED_SOURCE: &str = "reported-source.example";

#[derive(serde::Deserialize)]
struct Report {
    sources: Vec<String>,
}

/// The sources in the shipped file, as written there.
fn shipped() -> Vec<String> {
    let file = include_str!("../../../apps/server/src/blocked-sources.json");
    let reports: Vec<Report> = serde_json::from_str(file).unwrap_or_default();
    reports
        .into_iter()
        .flat_map(|report| report.sources)
        .collect()
}

/// Whole `owner/repo` names and whole hosts, lowercase.
static REPORTED: LazyLock<HashSet<String>> = LazyLock::new(|| {
    shipped()
        .iter()
        .map(|source| source.to_ascii_lowercase())
        .chain([EXAMPLE_REPORTED_SOURCE.to_string()])
        .collect()
});

/// The form the list holds for `source`: a GitHub repo as `owner/repo`, any
/// other address as its host, lowercase. A local path gives `None` or a form
/// that no list entry has.
fn listed_form(source: &str) -> Option<String> {
    let source = source.trim();
    let source = ["git:", "github:"]
        .iter()
        .find_map(|tag| source.strip_prefix(tag))
        .unwrap_or(source);
    let address = source.split_once("://").map_or(source, |(_, rest)| rest);
    let address = address.split(['?', '#']).next()?;
    // `:` ends the host of `git@github.com:owner/repo` and of `host:8443/x`.
    let (first, rest) = address.split_once(['/', ':']).unwrap_or((address, ""));
    let first = first.rsplit('@').next()?.to_ascii_lowercase();
    let mut parts = rest.split('/').filter(|part| !part.is_empty());
    // A GitHub owner has no dot, so a first part with one is a host.
    let owner = if first.contains('.') {
        if first.trim_start_matches("www.") != "github.com" {
            return Some(first);
        }
        parts.next()?.to_ascii_lowercase()
    } else {
        first
    };
    let repo = parts.next()?.split('@').next()?;
    let repo = repo.strip_suffix(".git").unwrap_or(repo);
    (!owner.is_empty() && !repo.is_empty())
        .then(|| format!("{owner}/{}", repo.to_ascii_lowercase()))
}

/// Whether `source` is on the list.
pub(crate) fn reported(source: &str) -> bool {
    listed_form(source).is_some_and(|form| REPORTED.contains(&form))
}

/// Stops an install from a source on the list, unless the caller has seen
/// the warning and `allowed` it. The message does not name the source: error
/// text reaches logs that people share, and the list names real accounts.
pub fn refuse_reported(source: Option<&str>, allowed: bool) -> Result<(), CoreError> {
    if allowed || !source.is_some_and(reported) {
        return Ok(());
    }
    Err(CoreError::new(
        ErrorCode::ReportedSource,
        "This source is on the list of sources reported for malware, so nothing was installed.",
    ))
}

/// Why an update leaves a skill as it is. A skipped step and `outdated` say
/// it after the skill's name.
pub const UPDATE_SKIPPED: &str = "from a source on the list of sources reported for malware";

/// Whether an update of `skill` in `scope` would fetch from a source on the
/// list: the scan marked a copy of it there, the mark its warning shows.
pub(crate) fn marked(inventory: &Inventory, skill: &str, scope: &RootScope) -> bool {
    let copies = inventory
        .skills
        .iter()
        .filter(|found| found.name.0 == skill)
        .flat_map(|found| &found.deployments);
    copies
        .filter(|copy| copy.root.scope == *scope)
        .any(|copy| copy.reported_source)
}

/// Why `outdated` leaves a dotagents skill out of its update command: one
/// `dotagents install` refreshes every skill of its `agents.toml`.
pub const UPDATE_SKIPPED_TOGETHER: &str = "dotagents updates all its skills at once, and one of them is from a source on the list of sources reported for malware";

/// The answer of an update that the list stopped: of the skill itself
/// (`own`), or of a dotagents skill whose install also refreshes one from a
/// source on the list. Like [`refuse_reported`], it names neither the source
/// nor the skill.
pub(crate) fn update_refused(own: bool) -> CoreError {
    CoreError::new(
        ErrorCode::ReportedSource,
        if own {
            "This skill's source is on the list of sources reported for malware, so nothing was updated.".to_string()
        } else {
            format!("{UPDATE_SKIPPED_TOGETHER}, so nothing was updated.")
        },
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use proptest::prelude::*;

    proptest! {
        /// Whichever way a person types a source on the shipped list, the
        /// add must find it there. A failure names the entry by its place in
        /// the file, never by its name.
        #[test]
        fn a_listed_source_is_found_in_every_spelling(pick in any::<prop::sample::Index>()) {
            let sources = shipped();
            prop_assert!(!sources.is_empty(), "blocked-sources.json did not parse");
            let at = pick.index(sources.len());
            let source = &sources[at];
            let spellings = if source.contains('/') {
                vec![
                    source.clone(),
                    source.to_ascii_uppercase(),
                    format!("{source}@a-skill"),
                    format!("{source}#main"),
                    format!("github:{source}"),
                    format!("https://github.com/{source}"),
                    format!("https://www.github.com/{source}.git"),
                    format!("https://github.com/{source}/tree/main/skills/a-skill"),
                    format!("https://github.com/{source}?path=skills%2Fa&ref=main"),
                    format!("git:https://github.com/{source}.git"),
                    format!("git@github.com:{source}.git"),
                ]
            } else {
                vec![
                    source.clone(),
                    source.to_ascii_uppercase(),
                    format!("https://{source}"),
                    format!("https://{source}/skills/a-skill?x=1"),
                    format!("http://{source}:8080/"),
                ]
            };
            for (spelling, typed) in spellings.iter().enumerate() {
                prop_assert!(reported(typed), "entry {at}, spelling {spelling}");
            }
        }
    }
}
