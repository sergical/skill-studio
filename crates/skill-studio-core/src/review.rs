//! Review dates in Skill Studio's own lease-guarded data file.
use crate::events::{EventDraft, EventKind, EventStatus};
use crate::identity::{EventId, SkillName};
use crate::ops::{Operation, Outcome};
use crate::ports::{ExclusiveGuard, MutationSession};
use crate::registry::{write_registry_document_locked, RegistryDocument};
use crate::{CoreError, ErrorCode, OpContext, Runtime};
use chrono::NaiveDate;
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;

/// A named skill and its optional review date. No date clears the saved date.
#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
pub struct ReviewRequest {
    /// Installed skill name.
    pub skill: String,
    /// Calendar date in YYYY-MM-DD form.
    pub date: Option<String>,
}
/// Saved review date after a set or clear.
#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
pub struct ReviewOutcome {
    /// Activity event for this change. Omitted when the date was already set or clear.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub event_id: Option<EventId>,
    /// Installed skill name.
    #[schemars(extend("x-untrusted" = true))]
    pub skill: String,
    /// None after clear.
    pub review_date: Option<String>,
}
impl Outcome for ReviewOutcome {
    fn event_id(&self) -> Option<EventId> {
        self.event_id.clone()
    }
}

#[derive(Default, Serialize, Deserialize)]
pub(crate) struct ReviewStore {
    #[serde(default)]
    write_version: u64,
    #[serde(default)]
    dates: BTreeMap<String, NaiveDate>,
    // The date and its restore receipt must land in one atomic write. A
    // later edit to another skill can then leave an interrupted Undo provable.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    restored_by: BTreeMap<String, EventId>,
}
impl RegistryDocument for ReviewStore {
    fn write_version(&self) -> u64 {
        self.write_version
    }
    fn set_write_version(&mut self, version: u64) {
        self.write_version = version;
    }
}
pub(crate) fn review_path(rt: &Runtime) -> std::path::PathBuf {
    rt.scope.home.canonical.join(".agents/review-dates.json")
}

impl ReviewStore {
    fn save_date(
        &mut self,
        rt: &Runtime,
        guard: &ExclusiveGuard,
        skill: &str,
        date: Option<NaiveDate>,
        restore_id: Option<&EventId>,
    ) -> Result<(), CoreError> {
        if let Some(id) = restore_id {
            self.restored_by.insert(skill.to_owned(), id.clone());
        } else {
            self.restored_by.remove(skill);
        }
        if let Some(date) = date {
            self.dates.insert(skill.to_owned(), date);
        } else {
            self.dates.remove(skill);
        }
        write_registry_document_locked(
            guard,
            rt.ports.fs.as_ref(),
            &rt.scope.home.canonical,
            &review_path(rt),
            self,
        )
    }
}

pub(crate) const RESTORE_DATE: &str = "restore_review_date";

#[derive(Deserialize, Serialize)]
struct ReviewEdit {
    restore: Option<NaiveDate>,
    expected: Option<NaiveDate>,
}

pub(crate) struct ReviewUndo {
    current: ReviewStore,
    edit: ReviewEdit,
}

impl ReviewEdit {
    fn from_inverse(
        rt: &Runtime,
        target: &crate::events::EventRecord,
        inverse: &serde_json::Value,
        path: &std::path::Path,
    ) -> Result<Option<Self>, CoreError> {
        if inverse["op"] != RESTORE_DATE {
            return Ok(None);
        }
        if path != review_path(rt)
            || !matches!(
                target.kind(),
                Some(EventKind::ReviewDateChange | EventKind::Restore)
            )
        {
            return Err(
                CoreError::new(ErrorCode::InvalidRequest, "Invalid review date restore").at(path),
            );
        }
        serde_json::from_value(inverse["review_date"].clone())
            .map(Some)
            .map_err(|_| {
                CoreError::new(
                    ErrorCode::InvalidRequest,
                    "The saved review date is invalid",
                )
            })
    }

    fn matches(&self, store: &ReviewStore, skill: &SkillName, retry: Option<&str>) -> bool {
        store.dates.get(&skill.0).copied() == self.expected
            || retry.is_some_and(|id| self.restored_by(store, skill, id))
    }

    fn restored_by(&self, store: &ReviewStore, skill: &SkillName, attempt: &str) -> bool {
        store.dates.get(&skill.0).copied() == self.restore
            && store
                .restored_by
                .get(&skill.0)
                .is_some_and(|id| id.0 == attempt)
    }
}

/// Comparing several events for a page needs one read of the current dates.
pub(crate) fn date_matches(
    rt: &Runtime,
    row: &crate::events::EventRecord,
    inverse: &serde_json::Value,
    path: &std::path::Path,
    dates: &mut Option<ReviewStore>,
    retry: Option<&str>,
) -> Result<Option<bool>, CoreError> {
    let Some(edit) = ReviewEdit::from_inverse(rt, row, inverse, path)? else {
        return Ok(None);
    };
    let current = match dates {
        Some(store) => store,
        None => dates.insert(load(rt)?),
    };
    Ok(Some(edit.matches(current, &row.skill, retry)))
}

impl ReviewUndo {
    pub(crate) fn prepare(
        rt: &Runtime,
        target: &crate::events::EventRecord,
        inverse: &serde_json::Value,
        path: &std::path::Path,
        force: bool,
        retry: Option<&str>,
    ) -> Result<Option<Self>, CoreError> {
        let Some(edit) = ReviewEdit::from_inverse(rt, target, inverse, path)? else {
            return Ok(None);
        };
        let current = load(rt)?;
        if !force && !edit.matches(&current, &target.skill, retry) {
            return Err(CoreError::restore_conflict(format!(
                "The review date for {} changed since this event",
                target.skill
            ))
            .at(path));
        }
        Ok(Some(Self { current, edit }))
    }

    pub(crate) fn restored_by(&self, skill: &SkillName, attempt: &str) -> bool {
        self.edit.restored_by(&self.current, skill, attempt)
    }

    pub(crate) fn mirror(&self, skill: &SkillName) -> serde_json::Value {
        serde_json::json!(ReviewEdit {
            restore: self.current.dates.get(&skill.0).copied(),
            expected: self.edit.restore
        })
    }

    pub(crate) fn apply(
        mut self,
        rt: &Runtime,
        guard: &ExclusiveGuard,
        skill: &SkillName,
        attempt: &EventId,
    ) -> Result<(), CoreError> {
        self.current
            .save_date(rt, guard, &skill.0, self.edit.restore, Some(attempt))
    }
}

/// The skills that have a saved review date.
pub(crate) fn saved_names(rt: &Runtime) -> Result<std::collections::BTreeSet<String>, CoreError> {
    Ok(load(rt)?.dates.into_keys().collect())
}

fn load(rt: &Runtime) -> Result<ReviewStore, CoreError> {
    let path = review_path(rt);
    match rt.ports.fs.read_capped(&path, 8 * 1024 * 1024) {
        Ok(bytes) => serde_json::from_slice(&bytes).map_err(|_| {
            CoreError::new(ErrorCode::InvalidRequest, "review dates file is malformed").at(&path)
        }),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(ReviewStore::default()),
        Err(e) => Err(CoreError::io(&path, e)),
    }
}
/// Set or clear one existing skill's review date.
pub fn review(
    rt: &Runtime,
    ctx: &OpContext,
    req: &ReviewRequest,
) -> Result<ReviewOutcome, CoreError> {
    rt.run(Operation::Review, ctx, || {
        let date = req
            .date
            .as_ref()
            .map(|date| {
                NaiveDate::parse_from_str(date, "%Y-%m-%d")
                    .ok()
                    .filter(|parsed| parsed.format("%Y-%m-%d").to_string() == *date)
                    .ok_or_else(|| {
                        CoreError::new(
                            ErrorCode::InvalidRequest,
                            "use a valid date in YYYY-MM-DD form",
                        )
                    })
            })
            .transpose()?;
        let skill = SkillName(req.skill.clone());
        let mut session = MutationSession::begin_for(rt, ctx, std::slice::from_ref(&skill))?;
        let mut store = load(rt)?;
        let clears_saved = req.date.is_none() && store.dates.contains_key(&req.skill);

        if !clears_saved && !session.fresh.skills.iter().any(|s| s.name.0 == req.skill) {
            return Err(crate::missing_skill::missing_skill(rt, ctx, &req.skill));
        }
        let mut outcome = ReviewOutcome {
            skill: req.skill.clone(),
            review_date: req.date.clone(),
            event_id: None,
        };
        let previous = store.dates.get(&req.skill).copied();
        if previous == date {
            return Ok(outcome);
        }
        let path = review_path(rt);
        let id = rt.ports.ids.next_event_id();
        let manifest =
            session
                .store
                .backup_paths(&session.guard, &id, std::slice::from_ref(&path))?;
        let before = manifest
            .entries
            .first()
            .and_then(|entry| entry.fingerprint.as_ref());
        let mut inverse = crate::events::restore_backup_inverse(&path, before, None);
        inverse["op"] = RESTORE_DATE.into();
        inverse["review_date"] = serde_json::json!(ReviewEdit {
            restore: previous,
            expected: date
        });
        session.store.record(
            &session.guard,
            &id,
            &EventDraft {
                kind: EventKind::ReviewDateChange,
                skill,
                harness: None,
                project_path: None,
                scope: Some("global".to_owned()),
                payload: serde_json::json!({ "before": previous, "after": date }),
                inverse: Some(inverse),
                backup_dir: Some(manifest.backup_dir),
            },
        )?;
        if let Err(error) = store.save_date(rt, &session.guard, &req.skill, date, None) {
            session
                .store
                .finish(&session.guard, &id, EventStatus::Failed, None)?;
            return Err(error);
        }
        session.store.finish(
            &session.guard,
            &id,
            EventStatus::Done,
            crate::events::fingerprint_path(rt.ports.fs.as_ref(), &path)?,
        )?;
        session.finish(rt, ctx);
        outcome.event_id = Some(id);
        Ok(outcome)
    })
}
/// Every saved review date, past or not, by skill name.
pub fn review_dates(
    rt: &Runtime,
    ctx: &OpContext,
) -> Result<BTreeMap<String, NaiveDate>, CoreError> {
    rt.run(Operation::ReviewDue, ctx, || Ok(load(rt)?.dates))
}

/// Saved dates strictly before today's UTC date from the runtime clock.
pub fn review_due(rt: &Runtime, ctx: &OpContext) -> Result<BTreeMap<String, NaiveDate>, CoreError> {
    rt.run(Operation::ReviewDue, ctx, || {
        let today = rt.ports.clock.now().date_naive();
        Ok(load(rt)?
            .dates
            .into_iter()
            .filter(|(_, date)| *date < today)
            .collect())
    })
}

/// One skill past its review date.
#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
pub struct ReviewRow {
    /// Skill name.
    #[schemars(extend("x-untrusted" = true))]
    pub skill: String,
    /// Saved date in YYYY-MM-DD form.
    pub review_date: String,
    /// Distinct sessions in the last 30 days, the `usage` default window.
    pub sessions: usize,
}
/// History that could not be counted.
#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
pub struct ReviewObservation {
    /// Skipped file or root.
    #[schemars(extend("x-untrusted" = true))]
    pub path: std::path::PathBuf,
    /// Why this history is unavailable.
    #[schemars(extend("x-untrusted" = true))]
    pub reason: String,
}
/// Due skills with usage completeness facts.
#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
pub struct ReviewDueReport {
    /// Skills sorted by name.
    pub rows: Vec<ReviewRow>,
    /// Counts may miss sessions.
    pub partial: bool,
    /// All usage observations.
    pub observations: Vec<ReviewObservation>,
}
impl Outcome for ReviewDueReport {
    fn status(&self) -> crate::ops::OpStatus {
        if self.partial {
            crate::ops::OpStatus::Partial
        } else {
            crate::ops::OpStatus::Ok
        }
    }
}
