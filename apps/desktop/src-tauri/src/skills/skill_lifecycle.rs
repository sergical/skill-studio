// ============================================================================
// Skills Module - skill_lifecycle
// Resolves a deployment or owner id from a current snapshot, revalidates
// path/owner, and previews owner-wide mutations. Commands acquire the
// per-root write lease (write_lease.rs) before calling into this module.
// ============================================================================

use std::path::Path;

use skill_studio_core::dotagents_ledger::DotagentsSkill;
use skill_studio_core::{ErrorCode, ErrorEntry};

use super::skill_deployment::{
    parse_deployment_id, BackingRelationship, DeploymentMutability, SkillDestination,
};
use super::skill_dto::{Deployment, InstallScope, InstalledSkill, LifecycleTarget};
use super::skill_ownership::{parse_owner_id, LifecycleOwnerKind, OwnershipLedgers};
use super::skill_refresh::{self, SkillRefreshState, SkillSnapshot};

/// One deployment a mutation will touch, for preview and confirmation.
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct AffectedDeployment {
    pub id: String,
    pub name: String,
    pub path: String,
    pub scope: String,
    pub destination: SkillDestination,
    pub owner_kind: LifecycleOwnerKind,
}

/// Snapshot lookup that refuses stale ids.
pub fn find_deployment<'a>(
    snapshot: &'a SkillSnapshot,
    deployment_id: &str,
) -> Result<(&'a InstalledSkill, &'a Deployment), String> {
    for skill in &snapshot.skills {
        if let Some(dep) = skill.deployments.iter().find(|d| d.id == deployment_id) {
            return Ok((skill, dep));
        }
    }
    Err(format!(
        "Copy {deployment_id} is not in the current snapshot"
    ))
}

/// Re-check that the live path still matches the id's scope/destination/name.
pub fn revalidate_deployment(deployment: &Deployment, expected_id: &str) -> Result<(), String> {
    if deployment.id != expected_id {
        return Err(format!(
            "Copy id drifted: expected {expected_id}, found {}",
            deployment.id
        ));
    }
    let parsed =
        parse_deployment_id(expected_id).ok_or_else(|| format!("Not a copy id: {expected_id}"))?;
    let path = Path::new(&deployment.path);
    let leaf = path.file_name().and_then(|n| n.to_str()).unwrap_or("");
    if leaf != parsed.name && !deployment.path.contains(&parsed.name) {
        return Err(format!(
            "Copy path {} no longer matches {}",
            deployment.path, parsed.name
        ));
    }
    if deployment.scope != parsed.scope {
        return Err(format!(
            "Copy scope drifted: id has {}, snapshot has {}",
            parsed.scope, deployment.scope
        ));
    }
    if deployment.destination != parsed.destination {
        return Err(format!(
            "Copy destination drifted: id has {}, snapshot has {}",
            parsed.destination.as_str(),
            deployment.destination.as_str()
        ));
    }
    Ok(())
}

pub(super) fn revalidate_deployment_fingerprint(
    deployment: &Deployment,
    action: &str,
) -> Result<(), ErrorEntry> {
    if deployment.content_hash.is_empty() {
        return Err(ErrorEntry::new(
            ErrorCode::StaleProposal,
            format!(
                "{action} refused: {} has no verifiable content fingerprint",
                deployment.path
            ),
        ));
    }
    let live_hash = super::core_content_hash::live_skill_content_hash(Path::new(&deployment.path))
        .map_err(|message| ErrorEntry::new(ErrorCode::Io, message))?;
    if live_hash != deployment.content_hash {
        return Err(ErrorEntry::new(
            ErrorCode::StaleProposal,
            format!(
                "{action} refused: {} changed during lifecycle resolution",
                deployment.path
            ),
        ));
    }
    Ok(())
}

/// Rebuild the filesystem and ledger view for a mutation with custom target
/// semantics, such as a broken-link repair or restoring a parked deployment.
/// Callers must acquire the per-root write lease first.
pub fn rebuild_fresh_lifecycle_snapshot(
    app: &tauri::AppHandle,
    refresh_state: &SkillRefreshState,
) -> Result<SkillSnapshot, String> {
    skill_refresh::rebuild_snapshot_now(app, refresh_state).map_err(String::from)
}

/// Resolve and verify a lifecycle target inside one already-fresh snapshot.
/// Owner targets validate every deployment that the owner CLI can touch, not
/// only the canonical deployment used to select the adapter.
pub fn resolve_lifecycle_target(
    snapshot: &SkillSnapshot,
    target: &LifecycleTarget,
    action: &str,
) -> Result<(InstalledSkill, Deployment), String> {
    resolve_lifecycle_target_checked(snapshot, target, action).map_err(|error| error.message)
}

pub(super) fn resolve_lifecycle_target_checked(
    snapshot: &SkillSnapshot,
    target: &LifecycleTarget,
    action: &str,
) -> Result<(InstalledSkill, Deployment), ErrorEntry> {
    match (&target.deployment_id, &target.owner_id) {
        (Some(id), None) => {
            let (skill, deployment) = find_deployment(snapshot, id)
                .map_err(|message| ErrorEntry::new(ErrorCode::NotFound, message))?;
            revalidate_deployment(deployment, id)
                .map_err(|message| ErrorEntry::new(ErrorCode::StaleProposal, message))?;
            require_mutable_target(deployment, action)?;
            revalidate_deployment_fingerprint(deployment, action)?;
            Ok((skill.clone(), deployment.clone()))
        }
        (None, Some(owner_id)) => {
            let affected = preview_owner_deployments(snapshot, owner_id)?;
            for affected_deployment in &affected {
                let (_, deployment) = find_deployment(snapshot, &affected_deployment.id)
                    .map_err(|message| ErrorEntry::new(ErrorCode::NotFound, message))?;
                revalidate_deployment(deployment, &affected_deployment.id)
                    .map_err(|message| ErrorEntry::new(ErrorCode::StaleProposal, message))?;
                if deployment.owner_id.as_deref() != Some(owner_id) {
                    return Err(ErrorEntry::new(
                        ErrorCode::OwnershipChanged,
                        format!("{action} refused: copy {} changed owner", deployment.id),
                    ));
                }
                revalidate_deployment_fingerprint(deployment, action)?;
            }
            let selected = affected
                .iter()
                .find(|affected_deployment| {
                    matches!(
                        find_deployment(snapshot, &affected_deployment.id),
                        Ok((_, found)) if matches!(found.backing, BackingRelationship::Canonical)
                    )
                })
                .unwrap_or(&affected[0]);
            let (skill, deployment) = find_deployment(snapshot, &selected.id)
                .map_err(|message| ErrorEntry::new(ErrorCode::NotFound, message))?;
            require_mutable_target(deployment, action)?;
            Ok((skill.clone(), deployment.clone()))
        }
        _ => Err(ErrorEntry::new(
            ErrorCode::InvalidRequest,
            "Lifecycle target must contain exactly one skill copy or one source",
        )),
    }
}

/// Require a direct deployment target to be safe for an owner adapter.
pub fn require_direct_deployment_mutable(
    deployment: &Deployment,
    action: &str,
) -> Result<(), String> {
    if deployment.owner_kind.is_mutable() && deployment.mutability == DeploymentMutability::Mutable
    {
        return Ok(());
    }
    Err(format!(
        "{action} is not available: {} is {} (read-only)",
        deployment.path,
        deployment.owner_kind.as_str()
    ))
}

/// Require a deployment that Update can run against. A wildcard dotagents
/// folder is read-only for every other action, because the next
/// `dotagents install` would bring back what they change, but that same
/// install is how its update runs.
pub fn require_update_target(deployment: &Deployment) -> Result<(), String> {
    if deployment.owner_kind == LifecycleOwnerKind::WildcardDotagents
        && matches!(deployment.backing, BackingRelationship::Canonical)
    {
        return Ok(());
    }
    require_direct_deployment_mutable(deployment, "Update")
}

/// The dotagents ledger entry an update of `deployment` would run against,
/// or the reason there is none to update from: no matching ledger, no entry,
/// a locked name no `agents.toml` entry selects, or a local `path:` folder.
/// A wildcard member with a `ref` updates from that ref; the update check
/// compares it with the same ref.
pub fn dotagents_update_entry<'a>(
    ledgers: &'a [OwnershipLedgers],
    deployment: &Deployment,
    skill_name: &str,
) -> Result<&'a DotagentsSkill, ErrorEntry> {
    let ledger = ledger_matching_deployment(ledgers, deployment).ok_or_else(|| {
        ErrorEntry::new(
            ErrorCode::NotFound,
            "Update is not available: the matching ownership ledger is missing",
        )
    })?;
    if let Some(error) = &ledger.ledger_error {
        return Err(error.clone());
    }
    let entry = ledger
        .dotagents
        .iter()
        .find(|entry| entry.name == skill_name)
        .ok_or_else(|| {
            ErrorEntry::new(
                ErrorCode::NotFound,
                format!("Update is not available: {skill_name} is not in the matching agents.lock"),
            )
        })?;
    if !entry.has_manifest_row && !entry.supplied_by_wildcard {
        return Err(ErrorEntry::new(
            ErrorCode::Unsupported,
            format!("Update is not available: no agents.toml entry selects {skill_name}, so dotagents install would not update it"),
        ));
    }
    if entry.is_local_path() {
        return Err(ErrorEntry::new(ErrorCode::Unsupported, "Update is not available: dotagents tracks this as a local folder; there is nothing upstream to update from"));
    }
    Ok(entry)
}

/// The deployment an owner-wide action runs its adapter against: the
/// canonical one when the owner has it, else the first.
pub fn owner_adapter_deployment<'a>(
    deployments: impl Iterator<Item = &'a Deployment>,
) -> Option<&'a Deployment> {
    let mut first = None;
    for deployment in deployments {
        if matches!(deployment.backing, BackingRelationship::Canonical) {
            return Some(deployment);
        }
        first.get_or_insert(deployment);
    }
    first
}

/// Why the update path refuses `deployment`, or `None` when it can run.
/// The one rule behind both `build_update_request` and the overlay that
/// decides which owners a skill lists as outdated, so the app never offers
/// an update it cannot run.
pub fn update_refusal(
    deployment: &Deployment,
    skill_name: &str,
    ledgers: &[OwnershipLedgers],
) -> Option<String> {
    if let Err(reason) = require_update_target(deployment) {
        return Some(reason);
    }
    if matches!(
        deployment.owner_kind,
        LifecycleOwnerKind::Dotagents | LifecycleOwnerKind::WildcardDotagents
    ) {
        return dotagents_update_entry(ledgers, deployment, skill_name)
            .err()
            .map(|error| error.message);
    }
    None
}

fn require_mutable_target(deployment: &Deployment, action: &str) -> Result<(), ErrorEntry> {
    if action != "Update" {
        return require_direct_deployment_mutable(deployment, action)
            .map_err(|message| ErrorEntry::new(ErrorCode::Unsupported, message));
    }
    // A refreshed scan also classifies a locked name as wildcard when its manifest cannot be read.
    if deployment.owner_kind == LifecycleOwnerKind::WildcardDotagents {
        let home = dirs::home_dir().ok_or_else(|| {
            ErrorEntry::new(ErrorCode::InvalidScope, "Could not find home directory")
        })?;
        super::skill_ownership::read_dotagents_skills(
            &home,
            deployment.project_path.as_deref().map(Path::new),
        )?;
    }
    require_update_target(deployment)
        .map_err(|message| ErrorEntry::new(ErrorCode::Unsupported, message))
}

/// Every deployment sharing `owner_id` in the current snapshot, including
/// read-only dependent links that an owner-wide action can clean up.
pub fn preview_owner_deployments(
    snapshot: &SkillSnapshot,
    owner_id: &str,
) -> Result<Vec<AffectedDeployment>, ErrorEntry> {
    let parsed = parse_owner_id(owner_id).ok_or_else(|| {
        ErrorEntry::new(
            ErrorCode::InvalidRequest,
            format!("Not an owner id: {owner_id}"),
        )
    })?;
    let mut out = Vec::new();
    for skill in &snapshot.skills {
        if skill.name != parsed.name {
            continue;
        }
        for dep in &skill.deployments {
            if dep.owner_id.as_deref() != Some(owner_id) {
                continue;
            }
            out.push(AffectedDeployment {
                id: dep.id.clone(),
                name: skill.name.clone(),
                path: dep.path.clone(),
                scope: dep.scope.clone(),
                destination: dep.destination,
                owner_kind: dep.owner_kind,
            });
        }
    }
    if out.is_empty() {
        return Err(ErrorEntry::new(
            ErrorCode::NotFound,
            format!("Owner {owner_id} has no matching copies in the current snapshot"),
        ));
    }
    Ok(out)
}

pub fn ledger_matching_deployment<'a>(
    ledgers: &'a [OwnershipLedgers],
    deployment: &Deployment,
) -> Option<&'a OwnershipLedgers> {
    let parsed = parse_deployment_id(&deployment.id)?;
    ledgers.iter().find(|ledger| match parsed.scope.as_str() {
        "global" => ledger.scope == InstallScope::Global,
        "project" => {
            ledger.scope == InstallScope::Project
                && ledger
                    .project_path
                    .as_ref()
                    .map(|p| p.to_string_lossy().to_string())
                    == parsed.project_path
        }
        _ => false,
    })
}
