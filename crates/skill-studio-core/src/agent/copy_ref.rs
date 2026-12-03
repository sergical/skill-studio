//! Copy refs: the short handle an agent uses for one copy of a skill.
//!
//! A ref is the first 8 hex characters of the SHA-256 of the copy's full
//! [`DeploymentId`]. It names a place, not its contents, so a write that
//! takes a ref checks the copy's full id and content again before it
//! changes anything (docs/spec-agent-surface.md, rule 3). Inputs accept a
//! ref or a full id.

use std::fmt::Write as _;

use sha2::{Digest, Sha256};

use crate::dto::{DeploymentDto, InstalledSkillDto, Inventory};
use crate::error::{CoreError, ErrorCode, FixCall};
use crate::identity::DeploymentId;

/// Hex characters in a copy ref.
pub const COPY_REF_LEN: usize = 8;

/// The ref of the copy with this full id: the first 8 hex characters of
/// the SHA-256 of the id's wire string.
pub fn copy_ref(id: &DeploymentId) -> String {
    let digest = Sha256::digest(id.as_str().as_bytes());
    let mut text = String::with_capacity(COPY_REF_LEN);
    for byte in digest.iter().take(COPY_REF_LEN / 2) {
        let _ = write!(text, "{byte:02x}");
    }
    text
}

/// True when `input` has the shape of a copy ref: 8 lowercase hex
/// characters.
pub fn looks_like_copy_ref(input: &str) -> bool {
    input.len() == COPY_REF_LEN
        && input
            .bytes()
            .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
}

/// The one copy in `inventory` that `input` (a ref or a full id) names,
/// with its skill. A ref that matches no copy or several is an
/// `invalid_request` or `ambiguous_target` error whose `fix.matches` lists the
/// matches and whose `fix` reads the skill (one skill) or lists the skills
/// (none, or several skills).
pub fn resolve_copy<'a>(
    inventory: &'a Inventory,
    input: &str,
) -> Result<(&'a InstalledSkillDto, &'a DeploymentDto), CoreError> {
    let input = input.trim();
    let full_id = input.starts_with(DeploymentId::PREFIX);
    let matches: Vec<_> = inventory
        .skills
        .iter()
        .flat_map(|skill| skill.deployments.iter().map(move |copy| (skill, copy)))
        .filter(|(_, copy)| {
            if full_id {
                copy.id.as_str() == input
            } else {
                copy_ref(&copy.id) == input
            }
        })
        .collect();
    match matches.as_slice() {
        [one] => Ok(*one),
        [] => {
            let mut fix = FixCall::new("skills", serde_json::json!({}));
            fix.matches = Some(Vec::new());
            Err(CoreError::new(
                ErrorCode::InvalidRequest,
                format!("No copy has the ref or id `{input}`. Refs change when a copy moves."),
            )
            .with_fix(fix))
        }
        several => {
            let mut names: Vec<&str> = several.iter().map(|(s, _)| s.name.0.as_str()).collect();
            names.dedup();
            let mut fix = match names.as_slice() {
                [name] => FixCall::new("skill", serde_json::json!({ "name": name })),
                _ => FixCall::new("skills", serde_json::json!({})),
            };
            fix.matches = Some(several.iter().map(|(_, copy)| copy.id.clone()).collect());
            Err(CoreError::new(
                ErrorCode::AmbiguousTarget,
                format!(
                    "Ref `{input}` matches {} copies. Pass a full id from fix.matches.",
                    several.len()
                ),
            )
            .with_fix(fix))
        }
    }
}
