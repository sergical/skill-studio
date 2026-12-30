// ============================================================================
// Skill Studio - Update for split copies
// Fetches a split skill's new version once into a scratch folder, then hands
// the files to `ops::update_split_copies`, which writes every live copy.
// ============================================================================

use std::path::Path;

use skill_studio_core::dto::InstallFile;
use skill_studio_core::error::ErrorCode;
use skill_studio_core::identity::{RootScope, SkillName};
use skill_studio_core::lock_file;
use skill_studio_core::ops;
use skill_studio_core::ports::{OpContext, Runtime};
use skill_studio_core::{SplitCopiesOutcome, SplitCopiesUpdate};

use super::github_lookup::{CommitLookup, TreeLookup};
use super::skill_deployment::SkillDestination;
use super::skill_dto::{ParsedSkillSource, ParsedSkillSourceKind};
use super::skill_fork::UpstreamFetch;
use super::skill_install::gather_copy_files;

/// The source of `name` as `npx skills` recorded it. A split leaves that
/// lock row alone, so it still names where the copies came from.
fn source_from_lock(home: &Path, name: &str) -> Result<ParsedSkillSource, String> {
    let fs = skill_studio_host::RealFs::new();
    let lock = lock_file::read_lock_file(&fs, &skill_studio_host::global_lock_file_path(home))
        .map_err(|e| e.to_string())?;
    let entry = lock
        .skills
        .get(name)
        .ok_or_else(|| format!("`{name}` has no source on record, so it cannot be updated"))?;
    if entry.source_type != "github" {
        return Err(format!(
            "`{name}` is not hosted on GitHub; only GitHub sources can update split copies"
        ));
    }
    let repo = skill_studio_core::dotagents_ledger::github_repo_from_source(&entry.source)
        .ok_or_else(|| format!("Could not determine {name}'s GitHub repo from its source"))?;
    let skill_path = entry.skill_path.clone().unwrap_or_default();
    let path = skill_path
        .strip_suffix("/SKILL.md")
        .unwrap_or(&skill_path)
        .to_string();
    Ok(ParsedSkillSource {
        kind: ParsedSkillSourceKind::Github,
        repo: Some(repo),
        path: Some(path).filter(|p| !p.is_empty()),
        git_ref: None,
        skill_name: Some(name.to_string()),
        url: None,
        local_path: None,
    })
}

/// Only a global per-harness copy takes part in a split update; any other
/// copy has no split to update, so the user gets a plain reason.
pub(crate) fn check_split_deployment(
    scope: &str,
    destination: SkillDestination,
) -> Result<(), String> {
    if scope == "global" && destination == SkillDestination::PerHarness {
        return Ok(());
    }
    Err("Update works for split copies in your home folder only. \
         This copy is not one, so it was left as it is."
        .to_string())
}

/// Fetches `name`'s new version once, then writes it to every live split
/// copy. Nothing is written to an agent folder unless the fetch succeeded.
pub(crate) fn update_split_skill(
    rt: &Runtime,
    ctx: &OpContext,
    home: &Path,
    name: &str,
    fetch: &dyn UpstreamFetch,
    lookup: &dyn CommitLookup,
    tree: &dyn TreeLookup,
) -> Result<SplitCopiesOutcome, crate::timing_log::CommandError> {
    let source = source_from_lock(home, name)?;
    // Read before the files, so a commit that lands in between leaves the
    // update offered again rather than hidden.
    let lock_folder_hash = {
        let repo = source.repo.as_deref().unwrap_or_default();
        let path = source.path.as_deref().unwrap_or_default();
        // Best effort: without it the copies still update and the lock row
        // stays as it is, so the next update check offers Update again.
        tree.tree_shas_at_head_uncached(repo)
            .ok()
            .and_then(|shas| shas.get(path).cloned())
    };
    let files: Vec<InstallFile> = gather_copy_files(&source, home, home, fetch, lookup, None)?;
    ops::update_split_copies(
        rt,
        ctx,
        &SplitCopiesUpdate {
            skill: SkillName(name.to_string()),
            scope: RootScope::Global,
            files,
            lock_folder_hash,
        },
    )
    .map_err(crate::timing_log::CommandError::from)
}

/// `Ok` when every live copy updated, otherwise the plain sentence the
/// toast shows: how many copies updated and why each other one was left.
pub(crate) fn split_update_result(
    name: &str,
    outcome: &SplitCopiesOutcome,
) -> Result<(), crate::timing_log::CommandError> {
    if outcome.updated.is_empty() && outcome.refused.is_empty() {
        return Err(crate::timing_log::CommandError::with_code(
            ErrorCode::AmbiguousTarget,
            format!("No copies of {name} are live to update. Each one is parked or turned off."),
        ));
    }
    if outcome.refused.is_empty() {
        return Ok(());
    }
    let left: Vec<String> = outcome
        .refused
        .iter()
        .map(|(path, reason)| format!("{}: {reason}", path.display()))
        .collect();
    Err(crate::timing_log::CommandError::with_code(
        outcome.copy_error_code.unwrap_or(ErrorCode::DriftConflict),
        format!(
            "Updated {} of {} copies of {name}. Left alone - {}",
            outcome.updated.len(),
            outcome.updated.len() + outcome.refused.len(),
            left.join("; ")
        ),
    ))
}
