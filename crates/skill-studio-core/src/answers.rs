//! Compact answers shared by CLI and MCP.
use crate::dto::ConflictReport;
use crate::identity::AgentId;
use crate::ops::Outcome;
use crate::ops_invocation::{InvocationMode, InvocationReport};
use crate::view::ViewList;
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet};
use std::path::Path;

/// Skills with one copy read as manual and another as automatic.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct InvocationMismatches {
    /// Skills in name order.
    pub skills: Vec<InvocationMismatch>,
    /// As [`InvocationReport::completeness`].
    #[serde(skip)]
    #[schemars(skip)]
    pub completeness: crate::dto::Completeness,
}

/// One skill in [`InvocationMismatches`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct InvocationMismatch {
    /// Skill name.
    #[schemars(extend("x-untrusted" = true))]
    pub skill: String,
    /// Agents that read a copy as manual only.
    pub manual: BTreeSet<AgentId>,
    /// Agents that read a copy as automatic.
    pub auto: BTreeSet<AgentId>,
}

impl Outcome for InvocationMismatches {
    const LISTS: &'static [ViewList<'static>] = &[ViewList::new("/skills", &["/skill"])];

    fn status(&self) -> crate::ops::OpStatus {
        self.completeness.into()
    }
}

/// Keeps only the skills whose agents disagree on invocation.
pub fn invocation_mismatches(report: &InvocationReport) -> InvocationMismatches {
    let mut skills: Vec<InvocationMismatch> = report
        .skills
        .iter()
        .filter(|skill| skill.mismatch)
        .map(|skill| {
            let agents = |mode: InvocationMode| {
                skill
                    .deployments
                    .iter()
                    .filter(|d| d.mode == mode)
                    .map(|d| d.harness.clone())
                    .collect()
            };
            InvocationMismatch {
                skill: skill.skill.0.clone(),
                manual: agents(InvocationMode::Manual),
                auto: agents(InvocationMode::Auto),
            }
        })
        .collect();
    skills.sort_by(|a, b| a.skill.cmp(&b.skill));
    InvocationMismatches {
        skills,
        completeness: report.completeness,
    }
}

type Pairs<'a> = BTreeSet<(&'a Path, &'a Path)>;

/// The copies of one skill grouped by identical content.
pub struct ConflictVersions<'a> {
    /// The skill folder's name.
    pub name: &'a str,
    /// How many differing pairs the scan found.
    pub pairs: usize,
    /// Paths with the same bytes, largest group first.
    pub versions: Vec<Vec<&'a Path>>,
}

/// Group the complete report before either surface pages its result.
pub fn conflict_versions(report: &ConflictReport) -> Vec<ConflictVersions<'_>> {
    let mut skills: BTreeMap<&str, (usize, Pairs<'_>)> = BTreeMap::new();
    for pair in &report.conflicts {
        let (count, pairs) = skills.entry(&pair.skill.0).or_default();
        *count += 1;
        pairs.insert((&pair.path_a, &pair.path_b));
        pairs.insert((&pair.path_b, &pair.path_a));
    }
    skills
        .into_iter()
        .map(|(name, (count, pairs))| ConflictVersions {
            name,
            pairs: count,
            versions: versions(&pairs),
        })
        .collect()
}

/// The report has a row for every two copies that differ, so two copies with
/// no row between them are the same version. Most copies first.
fn versions<'a>(pairs: &Pairs<'a>) -> Vec<Vec<&'a Path>> {
    let paths: BTreeSet<&Path> = pairs.iter().map(|(path, _)| *path).collect();
    let mut versions: Vec<Vec<&Path>> = Vec::new();
    for path in paths {
        match versions
            .iter_mut()
            .find(|version| !pairs.contains(&(version[0], path)))
        {
            Some(version) => version.push(path),
            None => versions.push(vec![path]),
        }
    }
    versions.sort_by_key(|version| std::cmp::Reverse(version.len()));
    versions
}
