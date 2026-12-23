//! The source check that the desktop app saves every 6 hours, and the one the
//! MCP server saves beside it. A read answers from them and asks GitHub only
//! about copies neither file covers. A saved answer counts only for the
//! revision that is installed now, so a skill updated after the check is
//! asked about again.

use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};

use chrono::{DateTime, Duration, Utc};
use serde::{Deserialize, Serialize};
use skill_studio_core::dto::Inventory;
use skill_studio_core::identity::OwnerId;
use skill_studio_core::ops::{outdated_owners_in, OwnerCurrency};
use skill_studio_core::ports::{OpContext, Runtime};
use skill_studio_core::skill_update_check::Currency;
use skill_studio_core::{CoreError, ErrorCode};

use crate::NoGhLookup;

/// The version of the saved file. A file of another version used other rules
/// for what counts as an update, and is not read.
pub const UPDATE_CHECK_VERSION: u32 = 3;

/// A saved answer is used for this long: how often the desktop app checks.
const MAX_AGE: Duration = Duration::hours(6);

/// The desktop app's saved check, under its app data folder.
pub fn desktop_update_check_path(app_data: &Path) -> PathBuf {
    app_data.join("skill-studio").join("update-check.json")
}

/// The part of the desktop app's saved check that a read needs.
#[derive(Debug, Serialize, Deserialize)]
struct SavedCheck {
    version: u32,
    #[serde(default, skip_serializing)]
    gh_status: GhStatus,
    owners: BTreeMap<String, SavedOwner>,
}

/// `ok` when `gh` could be used. The MCP server saves nothing otherwise.
#[derive(Debug, Deserialize)]
struct GhStatus {
    kind: String,
}

impl Default for GhStatus {
    fn default() -> Self {
        Self { kind: "ok".into() }
    }
}

/// One copy's answer. With an `error`, or without a `latest_commit`, GitHub
/// was asked and did not say.
#[derive(Debug, Clone, Serialize, Deserialize)]
struct SavedOwner {
    installed_commit: Option<String>,
    latest_commit: Option<String>,
    checked_at: DateTime<Utc>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    error: Option<String>,
}

impl SavedOwner {
    fn latest(&self) -> Option<&String> {
        self.latest_commit.as_ref().filter(|_| self.error.is_none())
    }
}

/// Every copy's currency, and when the oldest saved answer in it was checked.
#[derive(Debug)]
pub(crate) struct OwnerUpdates {
    pub(crate) by_owner: BTreeMap<OwnerId, OwnerCurrency>,
    /// `None` when GitHub was asked about every copy just now.
    pub(crate) saved_at: Option<DateTime<Utc>>,
}

/// Each installed copy's currency, from the saved checks beside
/// `desktop_cache` and, for the copies they do not cover, from `ask`, which
/// gets an inventory with only those skills. `ask` answers `None` when `gh`
/// is missing. `None` when nothing is known about any copy.
pub(crate) fn owner_updates(
    rt: &Runtime,
    ctx: &OpContext,
    inventory: &Inventory,
    desktop_cache: Option<&Path>,
    ask: impl FnOnce(&Inventory) -> Option<Result<BTreeMap<OwnerId, OwnerCurrency>, CoreError>>,
) -> Result<Option<OwnerUpdates>, CoreError> {
    let now = rt.ports.clock.now();
    let app_data = desktop_cache.and_then(Path::parent);
    let own =
        app_data.map(|dir| desktop_update_check_path(dir).with_file_name("mcp-update-check.json"));
    let mut saved = BTreeMap::new();
    for path in app_data
        .map(desktop_update_check_path)
        .into_iter()
        .chain(own.clone())
    {
        add_newer(&mut saved, read_recent(&path, now));
    }

    // Without GitHub this gives the revision each copy has now.
    let mut by_owner = outdated_owners_in(rt, ctx, inventory, &NoGhLookup, &NoGhLookup)?;
    let mut saved_at: Option<DateTime<Utc>> = None;
    let mut uncovered = BTreeSet::new();
    for (owner, currency) in by_owner.iter_mut().filter(|(_, c)| c.lookup_failed) {
        let answer = saved
            .get(owner.as_str())
            .filter(|answer| answer.installed_commit == currency.record.installed_commit);
        let Some(answer) = answer else {
            uncovered.insert(owner.clone());
            continue;
        };
        saved_at = Some(saved_at.map_or(answer.checked_at, |at| at.min(answer.checked_at)));
        if let Some(latest) = answer.latest() {
            currency.lookup_failed = false;
            currency.record.error = None;
            currency.record.latest_commit = Some(latest.clone());
            currency.record.currency = if answer.installed_commit.as_ref() == Some(latest) {
                Currency::UpToDate
            } else {
                Currency::UpdateAvailable
            };
        }
    }
    if uncovered.is_empty() {
        return Ok(Some(OwnerUpdates { by_owner, saved_at }));
    }

    let mut to_ask = inventory.clone();
    to_ask.skills.retain(|skill| {
        let mut owners = skill.deployments.iter().filter_map(|c| c.owner_id.as_ref());
        owners.any(|owner| uncovered.contains(owner))
    });
    let fresh = match ask(&to_ask) {
        Some(Ok(fresh)) => fresh,
        Some(Err(error)) if error.code == ErrorCode::Cancelled => return Err(error),
        Some(Err(_)) | None => BTreeMap::new(),
    };
    if fresh.is_empty() && saved_at.is_none() {
        return Ok(None);
    }
    if let Some(path) = own.filter(|_| fresh.values().any(|c| !c.lookup_failed)) {
        add_newer(&mut saved, answers(&fresh, now));
        save(&path, saved);
    }
    by_owner.extend(fresh);
    Ok(Some(OwnerUpdates { by_owner, saved_at }))
}

fn answers(
    fresh: &BTreeMap<OwnerId, OwnerCurrency>,
    now: DateTime<Utc>,
) -> BTreeMap<String, SavedOwner> {
    let asked = fresh
        .iter()
        .filter(|(_, c)| c.record.installed_commit.is_some());
    asked
        .map(|(owner, currency)| {
            let record = &currency.record;
            let answer = SavedOwner {
                installed_commit: record.installed_commit.clone(),
                latest_commit: record.latest_commit.clone(),
                checked_at: now,
                error: record.error.clone(),
            };
            (owner.as_str().to_owned(), answer)
        })
        .collect()
}

fn add_newer(saved: &mut BTreeMap<String, SavedOwner>, more: BTreeMap<String, SavedOwner>) {
    for (owner, answer) in more {
        if saved
            .get(&owner)
            .is_none_or(|old| old.checked_at <= answer.checked_at)
        {
            saved.insert(owner, answer);
        }
    }
}

/// The recent answers in a saved check. Empty when the file is missing, from
/// another version, or from a check that could not reach GitHub at all.
fn read_recent(path: &Path, now: DateTime<Utc>) -> BTreeMap<String, SavedOwner> {
    let check = std::fs::read(path)
        .ok()
        .and_then(|bytes| serde_json::from_slice::<SavedCheck>(&bytes).ok())
        .filter(|check| check.version == UPDATE_CHECK_VERSION && check.gh_status.kind == "ok")
        .filter(|check| {
            check
                .owners
                .values()
                .any(|answer| answer.latest().is_some())
        });
    let mut owners = check.map(|check| check.owners).unwrap_or_default();
    owners.retain(|_, answer| (now - answer.checked_at).abs() < MAX_AGE);
    owners
}

/// The answer is right without the file, so a failed save only costs the next
/// read its time.
fn save(path: &Path, owners: BTreeMap<String, SavedOwner>) {
    let check = SavedCheck {
        version: UPDATE_CHECK_VERSION,
        gh_status: GhStatus::default(),
        owners,
    };
    let temporary = path.with_extension(format!("{}.tmp", ulid::Ulid::generate()));
    let written = serde_json::to_vec(&check)
        .map_err(std::io::Error::from)
        .and_then(|bytes| {
            std::fs::create_dir_all(path.parent().unwrap_or(path))?;
            std::fs::write(&temporary, bytes)?;
            std::fs::rename(&temporary, path)
        });
    if let Err(error) = written {
        let _ = std::fs::remove_file(&temporary);
        eprintln!("Could not save the update check: {error}");
    }
}
