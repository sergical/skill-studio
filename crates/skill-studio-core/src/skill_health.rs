//! Skill problems and their impact on the agents that load the skill.

use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

/// Whether a problem stops an agent from loading the skill.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum ProblemLevel {
    /// An agent cannot load the skill.
    Broken,
    /// Agents load it; it still needs a look.
    Warning,
}

/// What kind of problem a skill has.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum ProblemCode {
    /// A copy is a link whose target is missing.
    BrokenLink,
    /// The header has no description, so no agent can pick the skill.
    NoDescription,
    /// The header is YAML that agents cannot read.
    UnreadableHeader,
    /// The header has a problem some agents skip the skill for.
    HeaderWarning,
    /// A copy's content differs from the library copy.
    CopiesDiffer,
}

/// How a header violation affects agents loading the skill. A cosmetic note
/// remains visible in diagnostics without counting toward Needs attention.
pub(crate) fn header_problem_level(violation: &str) -> Option<(ProblemLevel, ProblemCode)> {
    let unquoted_colon = violation.starts_with("invalid YAML frontmatter")
        && violation.ends_with(crate::frontmatter_repair::UNQUOTED_COLON_NOTE);
    if violation.starts_with("missing required frontmatter field: description") {
        return Some((ProblemLevel::Broken, ProblemCode::NoDescription));
    }
    if violation.starts_with("invalid YAML frontmatter") && !unquoted_colon {
        return Some((ProblemLevel::Broken, ProblemCode::UnreadableHeader));
    }
    let note = (violation.starts_with("name \"")
        && violation.contains("must be 1-64 lowercase a-z0-9 characters"))
        || matches!(
            violation,
            "description exceeds 1024 characters"
                | "compatibility exceeds 500 characters"
                | "SKILL.md exceeds recommended 500 lines"
        );
    (!note).then_some((ProblemLevel::Warning, ProblemCode::HeaderWarning))
}
