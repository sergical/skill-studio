//! The `overview` read: what an agent loads first. Counts, what needs
//! attention, and up to 10 candidates per job (unused, duplicate, broken),
//! each with what the agent needs to act and the call that acts on them.
//!
//! The counts are Home's (`homeCounts` in
//! `apps/desktop/src/components/Home/home-asks.ts`): own skills only,
//! parked skills left out, a skill counted once.
//!
//! Not yet here (later slices of docs/spec-agent-surface.md): the skill
//! lists that cut skills per agent, and Updates from the last source
//! check. Updates count only agent copies that missed the library's last
//! update, a local signal; `check_updates` asks each source.

use std::collections::BTreeMap;

use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

use crate::agent::agent_answer::AnswerPayload;
use crate::agent::copy_ref::copy_ref;
use crate::agent::skill_facts::{
    own_skill_facts, park_blockers, skill_dependents, AgentReadInputs, ProblemCode, ProblemLevel,
    SkillFacts, SkillStatus, UsageState,
};
use crate::agent::where_label::ProjectNames;
use crate::dto::DeploymentDto;
use crate::error::FixCall;
use crate::view::ViewList;

/// Candidates listed per job.
pub const CANDIDATES_PER_JOB: usize = 10;

/// What `updates` counts until `check_updates` exists in this answer.
pub const LOCAL_UPDATES_NOTE: &str =
    "Skills with an out-of-date agent copy. Use check_updates to ask the source.";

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
    /// Skills not used in the window that an agent with history reads.
    pub unused: CandidateGroup,
    /// Skills an agent can read from two places at once.
    pub duplicate: CandidateGroup,
    /// Skills an agent cannot load.
    pub broken: CandidateGroup,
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
        ViewList::new("/unused/skills", &["/name"]),
        ViewList::new("/duplicate/skills", &["/name"]),
        ViewList::new("/broken/skills", &["/name"]),
    ];

    fn finish_page(body: &mut serde_json::Value) {
        for job in ["unused", "duplicate", "broken"] {
            let group = &mut body[job];
            let Some(args) = group.pointer("/call/args") else {
                continue;
            };
            let (arg, row_key) = if job == "duplicate" {
                ("copies", "copies")
            } else {
                ("skills", "name")
            };
            let visible: std::collections::BTreeSet<_> = group["skills"]
                .as_array()
                .into_iter()
                .flatten()
                .flat_map(|row| match &row[row_key] {
                    serde_json::Value::String(name) => vec![name.as_str()],
                    serde_json::Value::Array(refs) => {
                        refs.iter().filter_map(serde_json::Value::as_str).collect()
                    }
                    _ => Vec::new(),
                })
                .collect();
            let args: Vec<_> = args[arg]
                .as_array()
                .into_iter()
                .flatten()
                .filter(|value| value.as_str().is_some_and(|s| visible.contains(s)))
                .cloned()
                .collect();
            if args.is_empty() {
                if let Some(group) = group.as_object_mut() {
                    group.remove("call");
                }
            } else {
                group["call"]["args"][arg] = args.into();
            }
        }
    }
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
    /// Skills with an agent copy that missed the library's last update.
    pub updates: usize,
    /// Where `updates` comes from.
    pub updates_from: String,
}

/// The candidates for one job and the call that acts on them.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct CandidateGroup {
    /// Skills in this group; `skills` lists the first 10.
    pub total: usize,
    /// The candidates, most worth acting on first.
    pub skills: Vec<Candidate>,
    /// The call that acts on the listed candidates that nothing blocks.
    /// Show it to the person first.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub call: Option<FixCall>,
}

/// One skill worth acting on.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct Candidate {
    /// Skill name.
    #[schemars(extend("x-untrusted" = true))]
    pub name: String,
    /// Uses in the window.
    pub uses: u32,
    /// Where the copies this is about are.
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
    /// For a broken skill: what is wrong.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub why: Option<ProblemCode>,
}

/// Builds the `overview` answer from one scan.
pub fn build_overview(
    inputs: &AgentReadInputs<'_>,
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
        warnings: with(SkillStatus::Warning) + inputs.inventory.lock_only.len(),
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
    let unused = candidate_group(
        &unused,
        |skills| FixCall::new("park", serde_json::json!({ "skills": skills })),
        |f| Candidate {
            r#where: copy_labels(&names, &f.live),
            blockers: park_blockers(f).into_iter().map(str::to_owned).collect(),
            ..candidate(inputs, f)
        },
    );

    let mut duplicate: Vec<&SkillFacts<'_>> = live
        .iter()
        .copied()
        .filter(|f| !f.duplicates.is_empty())
        .collect();
    duplicate.sort_by_key(|f| (std::cmp::Reverse(f.uses), f.name().to_owned()));
    let duplicate = duplicate_group(inputs, &names, &duplicate);

    let mut broken: Vec<&SkillFacts<'_>> = live.iter().copied().filter(|f| f.is_broken()).collect();
    broken.sort_by_key(|f| (std::cmp::Reverse(f.uses), f.name().to_owned()));
    let broken = candidate_group(
        &broken,
        |skills| FixCall::new("fix", serde_json::json!({ "skills": skills })),
        |f| {
            let problem = f.problems.iter().find(|p| p.level == ProblemLevel::Broken);
            Candidate {
                r#where: copy_labels(
                    &names,
                    &f.live
                        .iter()
                        .copied()
                        .filter(|c| {
                            problem.is_some_and(|p| {
                                p.copy.as_deref() == Some(copy_ref(&c.id).as_str())
                            })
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
        },
    );

    OverviewAnswer {
        counts,
        needs_attention,
        unused,
        duplicate,
        broken,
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
        why: None,
    }
}

/// The first 10 of `ranked` as candidates, and `call` over the listed ones
/// that nothing blocks.
fn candidate_group(
    ranked: &[&SkillFacts<'_>],
    call: impl FnOnce(Vec<String>) -> FixCall,
    to_candidate: impl Fn(&SkillFacts<'_>) -> Candidate,
) -> CandidateGroup {
    let skills: Vec<Candidate> = ranked
        .iter()
        .take(CANDIDATES_PER_JOB)
        .map(|f| to_candidate(f))
        .collect();
    let ready: Vec<String> = skills
        .iter()
        .filter(|c| c.blockers.is_empty())
        .map(|c| c.name.clone())
        .collect();
    CandidateGroup {
        total: ranked.len(),
        call: (!ready.is_empty()).then(|| call(ready)),
        skills,
    }
}

/// Duplicates act on copies, not skills: the call removes the copies
/// an agent sees in addition to its preferred copy, by ref. `remove` answers
/// with a plan first.
fn duplicate_group(
    inputs: &AgentReadInputs<'_>,
    names: &ProjectNames,
    ranked: &[&SkillFacts<'_>],
) -> CandidateGroup {
    let mut group = candidate_group(
        ranked,
        |_| FixCall::new("remove", serde_json::json!({})),
        |f| Candidate {
            r#where: copy_labels(names, &f.duplicates),
            copies: f.duplicates.iter().map(|c| copy_ref(&c.id)).collect(),
            blockers: f
                .duplicates
                .iter()
                .any(|c| c.in_git_repo)
                .then(|| "in_git_repo".to_owned())
                .into_iter()
                .collect(),
            ..candidate(inputs, f)
        },
    );
    let refs: Vec<&String> = group
        .skills
        .iter()
        .filter(|c| c.blockers.is_empty())
        .flat_map(|c| &c.copies)
        .collect();
    group.call =
        (!refs.is_empty()).then(|| FixCall::new("remove", serde_json::json!({ "copies": refs })));
    group
}
