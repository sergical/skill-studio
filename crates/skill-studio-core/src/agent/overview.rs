//! The `overview` read: what an agent loads first. Counts, what needs
//! attention, and up to 10 candidates per job (unused, duplicate, broken),
//! each with what the agent needs to act and the call that acts on them.
//!
//! The counts are Home's (`homeCounts` in
//! `apps/desktop/src/components/Home/home-asks.ts`): own skills only,
//! parked skills left out, a skill counted once.
//!
//! `skill_lists` counts, per agent, the skills its home skill list cuts;
//! the host adds it from the listing estimate. `updates` starts as the
//! local stale-copy count. The host replaces it with the per-copy source
//! check (`ops::outdated_owners_in`, the same check Home saves), so the
//! number an agent reads matches Home for that home.

use std::collections::BTreeMap;

use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

use crate::agent::agent_answer::AnswerPayload;
use crate::agent::copy_ref::copy_ref;
use crate::agent::skill_facts::{
    extra_copy_blockers, flagged_plugin_facts, is_needed_by_a_skill, own_skill_facts,
    skill_dependents, AgentReadInputs, ProblemCode, ProblemLevel, SkillFacts, SkillStatus,
    UsageState,
};
use crate::agent::usage_compare::{compare_skill, CompareEvidence, UsageAdvice};
use crate::agent::where_label::ProjectNames;
use crate::dto::{DeploymentDto, InstalledSkillDto};
use crate::error::FixCall;
use crate::identity::{OwnerId, RootKind};
use crate::ops::OwnerCurrency;
use crate::skill_health::is_own_copy;
use crate::skill_update_check::Currency;
use crate::view::ViewList;

/// Candidates listed per job.
pub const CANDIDATES_PER_JOB: usize = 10;

/// Places, copies and dependents shown per candidate in a short answer.
pub const SHOWN_PER_LIST: usize = 3;

/// Blocks a park suggestion: some of the evidence was not read.
const INCOMPLETE_EVIDENCE: &str = "incomplete_evidence";

/// The local evidence `build_overview` counts before the host replaces it.
pub const LOCAL_UPDATES_NOTE: &str =
    "Skills with an agent copy that missed the last library update.";

/// `updates` after the per-copy source check ran.
pub const SOURCE_UPDATES_NOTE: &str =
    "Counts each skill once if any installed copy is behind its source, even if Home cannot update it. Excludes plugins.";

/// The check ran, and GitHub could not be asked about at least one copy.
pub const SOURCE_UPDATES_PARTIAL: &str =
    "Counts each skill once if any installed copy is behind its source, even if Home cannot update it. Copies GitHub could not be asked about are left out. Excludes plugins.";

/// `gh` is missing, or the source check failed. The count is 0.
pub const SOURCE_UPDATES_UNAVAILABLE: &str =
    "The source check did not run, so this count is 0. Plugin updates are not included.";

/// Says how old the check behind the count is, and what gives a newer one.
pub fn saved_check_age(age: chrono::Duration) -> String {
    let when = match (age.num_hours(), age.num_minutes()) {
        (0, minutes) if minutes < 1 => "less than a minute".to_owned(),
        (0, minutes) => format!("{minutes} min"),
        (hours, _) => format!("{hours} h"),
    };
    format!("Checked {when} ago; `check_updates` asks GitHub now.")
}

/// Input of `overview`.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(default, deny_unknown_fields)]
pub struct OverviewRequest {
    /// `full` raises the size limit from 4 KB to 32 KB.
    pub detail: crate::agent::AnswerDetail,
    /// Continue a cut candidate list with the `next` of its `page`.
    pub cursor: Option<String>,
}

impl OverviewRequest {
    /// The paging part of the input.
    pub fn view(&self) -> crate::view::ViewRequest {
        crate::view::ViewRequest {
            cursor: self.cursor.clone(),
            ..crate::view::ViewRequest::default()
        }
    }
}

/// The `overview` answer.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct OverviewAnswer {
    /// Skill counts over the window.
    pub counts: OverviewCounts,
    /// Skills that need the person: Broken, Warnings and Updates.
    pub needs_attention: NeedsAttention,
    /// Skills an agent cannot load.
    pub broken: CandidateGroup,
    /// Skills not used in the window that an agent with history reads.
    /// `skills` holds only those nothing blocks; `blocked` counts the rest.
    pub unused: CandidateGroup,
    /// Skills an agent can read from two places at once.
    pub duplicate: CandidateGroup,
    /// Per agent, the skills its skill list shortens, lists by name only
    /// or leaves out because of its budget; agents that cut none are left
    /// out. `skill_lists` names them.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub skill_lists: BTreeMap<String, crate::agent::skill_lists::SkillListCut>,
    /// Some of the disk or history could not be read.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub partial: bool,
    /// What could not be read.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    #[schemars(extend("x-untrusted" = true))]
    pub notes: Vec<String>,
}

impl AnswerPayload for OverviewAnswer {
    const LISTS: &'static [ViewList<'static>] = &[
        ViewList::new("/broken/skills", &["/name"]),
        ViewList::new("/unused/skills", &["/name"]),
        ViewList::new("/duplicate/skills", &["/name"]),
    ];

    fn finish_page(body: &mut serde_json::Value) {
        for job in ["unused", "duplicate"] {
            keep_visible_targets(&mut body[job]);
        }
    }

    /// A call needs complete evidence: an answer read past a running change
    /// may miss a dependent being written, so every unused skill is blocked.
    fn mark_partial(&mut self, note: String) {
        self.partial = true;
        self.notes.push(note);
        self.unused.call = None;
        self.duplicate.call = None;
        self.duplicate.call_effect = None;
        self.unused.skills.clear();
        if self.unused.total > 0 {
            self.unused
                .blocked
                .insert(INCOMPLETE_EVIDENCE.to_owned(), self.unused.total);
        }
    }
}

/// Cuts a group's call down to the names or copy refs its rows still show.
fn keep_visible_targets(group: &mut serde_json::Value) {
    let Some(targets) = group
        .pointer("/call/args/skills")
        .and_then(serde_json::Value::as_array)
    else {
        return;
    };
    let shown = |target: &serde_json::Value| {
        group["skills"].as_array().is_some_and(|rows| {
            rows.iter().any(|row| {
                &row["name"] == target
                    || row["copies"]
                        .as_array()
                        .is_some_and(|copies| copies.contains(target))
            })
        })
    };
    let visible: Vec<_> = targets.iter().filter(|t| shown(t)).cloned().collect();
    if visible.is_empty() {
        if let Some(group) = group.as_object_mut() {
            group.remove("call");
            group.remove("call_effect");
        }
    } else {
        group["call"]["args"]["skills"] = visible.into();
    }
}

/// The person did not choose these skills, so the call to copy changes nothing.
fn park_preview(targets: &[&String]) -> FixCall {
    FixCall::new(
        "park",
        serde_json::json!({ "skills": targets, "dry_run": true }),
    )
}

/// Skill counts, each skill once. Parked skills count only in `parked`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct OverviewCounts {
    /// Days the uses count over.
    pub window_days: u32,
    /// Own skills that are not parked.
    pub skills: usize,
    /// Skills with a use in the window.
    pub used: usize,
    /// Skills with no use that an agent with readable history reads.
    pub unused: usize,
    /// Skills with no use that no agent with readable history reads.
    pub no_history: usize,
    /// Parked skills.
    pub parked: usize,
    /// Skills each agent loads.
    pub agents: BTreeMap<String, usize>,
}

/// Skills that need the person, each counted once per group.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct NeedsAttention {
    /// Skills an agent cannot load.
    pub broken: usize,
    /// Skills agents load that still need a look, lock entries with no
    /// folder included.
    pub warnings: usize,
    /// Skills with an installed copy behind its source, each once.
    /// Parked skills are left out. `updates_from` says whether the check ran.
    pub updates: usize,
    /// Where `updates` comes from.
    pub updates_from: String,
}

/// The candidates for one job and the call that acts on them.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct CandidateGroup {
    /// Skills in this group; `skills` lists up to 10.
    pub total: usize,
    /// The candidates, most worth acting on first.
    pub skills: Vec<Candidate>,
    /// Unused skills with something against parking them, counted by reason.
    /// A skill counts once per reason. The `skills` tool lists them.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub blocked: BTreeMap<String, usize>,
    /// The call that previews the change to the listed candidates that nothing
    /// blocks. Repeat it without `dry_run` once the person agrees.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub call: Option<FixCall>,
    /// What `call` changes, when its tool alone does not say.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub call_effect: Option<String>,
}

/// One skill worth acting on.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct Candidate {
    /// Skill name.
    #[schemars(extend("x-untrusted" = true))]
    pub name: String,
    /// Uses in the window.
    pub uses: u32,
    /// Where the copies this is about are. For a duplicate, one place per
    /// entry of `copies`, in the same order.
    #[schemars(extend("x-untrusted" = true))]
    pub r#where: Vec<String>,
    /// Refs of the copies this is about, for a duplicate: the copies whose
    /// locations overlap for at least one agent.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub copies: Vec<String>,
    /// Skills that need or hand off to this one and stop working without it.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    #[schemars(extend("x-untrusted" = true))]
    pub dependents: Vec<String>,
    /// What would make the change surprising, such as `in_git_repo`.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub blockers: Vec<String>,
    /// How many more `where`, `copies` and `dependents` there are than
    /// shown. `skill` lists them all.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub left_out: BTreeMap<String, usize>,
    /// For a broken skill: what is wrong.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[schemars(schema_with = "broken_code_schema")]
    pub why: Option<ProblemCode>,
}

impl OverviewAnswer {
    /// Cuts each candidate's lists to [`SHOWN_PER_LIST`] and counts the
    /// rest: a skill copied into many worktrees would fill the answer.
    pub fn shorten_candidates(&mut self) {
        for group in [&mut self.broken, &mut self.unused, &mut self.duplicate] {
            for row in &mut group.skills {
                for (name, list) in [
                    ("where", &mut row.r#where),
                    ("copies", &mut row.copies),
                    ("dependents", &mut row.dependents),
                ] {
                    if list.len() > SHOWN_PER_LIST {
                        row.left_out
                            .insert(name.to_owned(), list.len() - SHOWN_PER_LIST);
                        list.truncate(SHOWN_PER_LIST);
                    }
                }
            }
        }
    }
}

/// `why` holds only a Broken code, so its schema lists those codes alone,
/// without their descriptions: `tools/list` repeats it once per job, and
/// the `skill` answer explains each problem.
fn broken_code_schema(_: &mut schemars::SchemaGenerator) -> schemars::Schema {
    schemars::json_schema!({
        "type": "string",
        "enum": ProblemCode::BROKEN,
    })
}

/// Skills Home counts as updates from a fresh per-copy check: not parked,
/// and at least one lifecycle owner whose source is newer than the install.
/// A skill counts once. Plugin copies have no lifecycle owner here.
pub fn source_update_count(
    skills: &[InstalledSkillDto],
    by_owner: &BTreeMap<OwnerId, OwnerCurrency>,
) -> usize {
    skills
        .iter()
        .filter(|skill| {
            let own: Vec<_> = skill
                .deployments
                .iter()
                .filter(|c| is_own_copy(c))
                .collect();
            if own.is_empty() || own.iter().all(|copy| copy.root.kind == RootKind::Parked) {
                return false;
            }
            own.iter().any(|copy| {
                copy.owner_id.as_ref().is_some_and(|id| {
                    by_owner.get(id).is_some_and(|currency| {
                        currency.record.currency == Currency::UpdateAvailable
                    })
                })
            })
        })
        .count()
}

/// Builds the `overview` answer from one scan.
pub fn build_overview(
    rt: &crate::ports::Runtime,
    inputs: &AgentReadInputs<'_>,
    evidence: CompareEvidence<'_>,
    partial: bool,
    notes: Vec<String>,
) -> OverviewAnswer {
    let facts = own_skill_facts(inputs);
    let names = ProjectNames::for_inventory(inputs.inventory);
    let live: Vec<&SkillFacts<'_>> = facts.iter().filter(|f| !f.parked).collect();

    let mut agents: BTreeMap<String, usize> = BTreeMap::new();
    for skill in &live {
        for agent in &skill.readers {
            *agents.entry(agent.to_string()).or_default() += 1;
        }
    }
    let count = |state: UsageState| live.iter().filter(|f| f.usage == state).count();
    let counts = OverviewCounts {
        window_days: inputs.window_days,
        skills: live.len(),
        used: count(UsageState::Used),
        unused: count(UsageState::Unused),
        no_history: count(UsageState::NoHistory),
        parked: facts.iter().filter(|f| f.parked).count(),
        agents,
    };
    let with = |status: SkillStatus| live.iter().filter(|f| f.statuses.contains(&status)).count();
    let needs_attention = NeedsAttention {
        broken: with(SkillStatus::Broken),
        warnings: with(SkillStatus::Warning)
            + flagged_plugin_facts(inputs).len()
            + inputs.inventory.lock_only.len(),
        updates: with(SkillStatus::Update),
        updates_from: LOCAL_UPDATES_NOTE.to_owned(),
    };

    let mut unused: Vec<&SkillFacts<'_>> = live
        .iter()
        .copied()
        .filter(|f| f.usage == UsageState::Unused)
        .collect();
    // Home's order: skills an agent may load on its own first, then by name.
    unused.sort_by_key(|f| (!f.model_invocable(), f.name().to_owned()));
    let history = crate::ops::BatchHistory::default();
    let mut unused = unused_group(&unused, |f| {
        let mut row = candidate(inputs, f);
        row.r#where = copy_labels(&names, &f.live);
        if f.live.iter().any(|c| c.in_git_repo) {
            row.blockers.push("in_git_repo".into());
        }
        if !row.dependents.is_empty() {
            row.blockers.push("has_dependents".into());
        }
        if !evidence.complete {
            row.blockers.push(INCOMPLETE_EVIDENCE.into());
        }
        if !inputs.live_scope {
            row.blockers.push("read_only_scope".into());
        }
        if row.blockers.is_empty() {
            if let Err(error) = crate::ops::resolve_scanned_batch_copies(
                rt,
                &history,
                f.skill,
                crate::ops::BatchAction::RecommendPark,
            ) {
                row.blockers.push(error.code.as_str().into());
            } else if compare_skill(inputs, &evidence, f).advice != UsageAdvice::Park {
                row.blockers.push("not_recommended".into());
            }
        }
        row
    });
    let ready: Vec<_> = unused.skills.iter().map(|row| &row.name).collect();
    if !ready.is_empty() {
        unused.call = Some(park_preview(&ready));
    }

    let mut duplicate: Vec<&SkillFacts<'_>> = live
        .iter()
        .copied()
        .filter(|f| !f.duplicates.is_empty())
        .collect();
    let duplicate_blockers = |f: &SkillFacts<'_>| {
        let mut blockers = extra_copy_blockers(f.skill, &f.duplicates, inputs.catalog);
        if is_needed_by_a_skill(inputs.links, f.name()) {
            blockers.push("has_dependents");
        }
        if !evidence.complete {
            blockers.push(INCOMPLETE_EVIDENCE);
        }
        blockers
    };
    duplicate.sort_by_cached_key(|f| {
        let blocked = !duplicate_blockers(f).is_empty();
        (blocked, std::cmp::Reverse(f.uses), f.name().to_owned())
    });
    let mut duplicate = candidate_group(&duplicate, |f| {
        let mut copies: Vec<_> = f
            .duplicates
            .iter()
            .map(|c| (names.copy_label(c), copy_ref(&c.id)))
            .collect();
        copies.sort_unstable();
        let (places, refs) = copies.into_iter().unzip();
        Candidate {
            r#where: places,
            copies: refs,
            blockers: duplicate_blockers(f)
                .into_iter()
                .map(str::to_owned)
                .collect(),
            ..candidate(inputs, f)
        }
    });

    // Nothing blocks these copies, so every agent keeps each skill through
    // another one.
    let extra: Vec<_> = duplicate
        .skills
        .iter()
        .filter(|row| row.blockers.is_empty())
        .flat_map(|row| &row.copies)
        .collect();
    if inputs.live_scope && !extra.is_empty() {
        duplicate.call = Some(park_preview(&extra));
        duplicate.call_effect = Some(
            "Would move only these extra copies. Every agent keeps each skill through its other copy."
                .to_owned(),
        );
    }

    let mut broken: Vec<&SkillFacts<'_>> = live.iter().copied().filter(|f| f.is_broken()).collect();
    broken.sort_by_key(|f| (std::cmp::Reverse(f.uses), f.name().to_owned()));
    let broken = candidate_group(&broken, |f| {
        let problem = f.problems.iter().find(|p| p.level == ProblemLevel::Broken);
        Candidate {
            r#where: copy_labels(
                &names,
                &f.live
                    .iter()
                    .copied()
                    .filter(|c| {
                        problem.is_some_and(|p| p.copy.as_deref() == Some(copy_ref(&c.id).as_str()))
                    })
                    .collect::<Vec<_>>(),
            ),
            blockers: (!f
                .problems
                .iter()
                .any(|p| p.level == ProblemLevel::Broken && p.fix.is_some()))
            .then(|| "manual_repair".to_owned())
            .into_iter()
            .collect(),
            why: problem.map(|p| p.code),
            ..candidate(inputs, f)
        }
    });

    OverviewAnswer {
        counts,
        needs_attention,
        broken,
        unused,
        duplicate,
        skill_lists: BTreeMap::new(),
        partial,
        notes,
    }
}

/// The places of `copies`, sorted, each once.
fn copy_labels(names: &ProjectNames, copies: &[&DeploymentDto]) -> Vec<String> {
    let mut labels: Vec<String> = copies.iter().map(|c| names.copy_label(c)).collect();
    labels.sort_unstable();
    labels.dedup();
    labels
}

fn candidate(inputs: &AgentReadInputs<'_>, facts: &SkillFacts<'_>) -> Candidate {
    Candidate {
        name: facts.name().to_owned(),
        uses: facts.uses,
        r#where: Vec::new(),
        copies: Vec::new(),
        dependents: skill_dependents(inputs.links, facts.name())
            .into_iter()
            .map(str::to_owned)
            .collect(),
        blockers: Vec::new(),
        left_out: BTreeMap::new(),
        why: None,
    }
}

/// The first ten skills nothing blocks, in Home order. The others have no
/// call to make, so they are counts per reason, not rows.
fn unused_group(
    ranked: &[&SkillFacts<'_>],
    to_candidate: impl Fn(&SkillFacts<'_>) -> Candidate,
) -> CandidateGroup {
    let mut group = CandidateGroup {
        total: ranked.len(),
        ..CandidateGroup::default()
    };
    for facts in ranked {
        let row = to_candidate(facts);
        if row.blockers.is_empty() && group.skills.len() < CANDIDATES_PER_JOB {
            group.skills.push(row);
        } else {
            for blocker in row.blockers {
                *group.blocked.entry(blocker).or_default() += 1;
            }
        }
    }
    group
}

/// The first ten candidates, with a count of the full group.
fn candidate_group(
    ranked: &[&SkillFacts<'_>],
    to_candidate: impl Fn(&SkillFacts<'_>) -> Candidate,
) -> CandidateGroup {
    let skills: Vec<Candidate> = ranked
        .iter()
        .take(CANDIDATES_PER_JOB)
        .map(|f| to_candidate(f))
        .collect();
    CandidateGroup {
        total: ranked.len(),
        skills,
        ..CandidateGroup::default()
    }
}
