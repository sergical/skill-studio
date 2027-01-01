// ============================================================================
// Skills Module - Skill Assembly
// Pure merge of core's scan Inventory into InstalledSkill records, one per
// skill name across all its deployments. Never touches the filesystem -
// every rule here is testable with hand-built DeploymentDto fixtures. Every
// scan fact (identity, destination, owner, backing, content facts) comes
// straight from `skill_studio_core::ops::scan`'s output; this module only
// adds assembly concerns scan doesn't have an opinion on: lock-file
// metadata, per-skill aggregation, and the LinkedTo target id core's DTO
// intentionally omits (see `resolve_linked_backing_ids`).
// ============================================================================

use std::collections::HashMap;
use std::path::Path;

use skill_studio_core::dto::{DeploymentDto, InstalledSkillDto, LockOnlySkill};
use skill_studio_core::harness::HarnessCatalog;
use skill_studio_core::identity::{
    AgentId as CoreAgentId, BackingRelationship as CoreBackingRelationship, DeploymentId,
    DeploymentMutability as CoreDeploymentMutability, LifecycleOwnerKind as CoreLifecycleOwnerKind,
    RootKind, RootRef, RootScope, SkillDestination as CoreSkillDestination, SourceKind,
};
use skill_studio_core::skill_health::{inventory_health, ProblemCode, SkillHealth};

use super::frontmatter::invocation_policy_from;
use super::skill_deployment::{
    BackingRelationship, DeploymentMutability, SkillDestination, UNIVERSAL_ROOT_LABEL,
};
use super::skill_dto::{Deployment, DisabledBy, InstalledSkill, ParkedOrigin, PluginInfo};
use super::skill_ownership::LifecycleOwnerKind;
use skill_studio_core::lock_file::SkillLockFile;

fn destination_from_core(destination: CoreSkillDestination) -> SkillDestination {
    match destination {
        CoreSkillDestination::Universal => SkillDestination::Universal,
        CoreSkillDestination::PerHarness => SkillDestination::PerHarness,
    }
}

fn owner_kind_from_core(kind: CoreLifecycleOwnerKind) -> LifecycleOwnerKind {
    match kind {
        CoreLifecycleOwnerKind::SkillsSh => LifecycleOwnerKind::SkillsSh,
        CoreLifecycleOwnerKind::Dotagents => LifecycleOwnerKind::Dotagents,
        CoreLifecycleOwnerKind::Copy => LifecycleOwnerKind::Copy,
        CoreLifecycleOwnerKind::Fork => LifecycleOwnerKind::Fork,
        CoreLifecycleOwnerKind::Plugin => LifecycleOwnerKind::Plugin,
        CoreLifecycleOwnerKind::InRepo => LifecycleOwnerKind::InRepo,
        CoreLifecycleOwnerKind::Manual => LifecycleOwnerKind::Manual,
        CoreLifecycleOwnerKind::WildcardDotagents => LifecycleOwnerKind::WildcardDotagents,
        CoreLifecycleOwnerKind::Ambiguous => LifecycleOwnerKind::Ambiguous,
    }
}

fn mutability_from_core(mutability: CoreDeploymentMutability) -> DeploymentMutability {
    match mutability {
        CoreDeploymentMutability::Mutable => DeploymentMutability::Mutable,
        CoreDeploymentMutability::ReadOnly => DeploymentMutability::ReadOnly,
    }
}

fn backing_from_core(backing: CoreBackingRelationship) -> BackingRelationship {
    match backing {
        CoreBackingRelationship::Canonical => BackingRelationship::Canonical,
        CoreBackingRelationship::Independent => BackingRelationship::Independent,
        // Core's `BackingRelationship` carries no target id (a documented
        // parity exclusion - the id format is a core-internal detail).
        // `resolve_linked_backing_ids` fills this in once every deployment
        // in this skill's group has been assembled.
        CoreBackingRelationship::LinkedTo => BackingRelationship::LinkedTo {
            deployment_id: String::new(),
        },
    }
}

/// Desktop's `agent` label - the display name for a harness, or the
/// compatibility labels `shared`/`parked` for the roots that aren't
/// harness-owned. `RootRef::kind` alone decides which case applies; `harness`
/// is only consulted for the harness-owned cases (`scan_targets`/
/// `plugin_scan_targets` in `ops.rs` set it exactly there, `None` otherwise).
fn agent_label_from_core(root: &RootRef, harness: Option<&CoreAgentId>) -> String {
    match &root.kind {
        RootKind::Universal => UNIVERSAL_ROOT_LABEL.to_string(),
        RootKind::Parked => "parked".to_string(),
        RootKind::Harness(_) | RootKind::Legacy(_) | RootKind::PluginCache(_) => harness
            .map(|id| agent_display_label(id.as_str()).to_string())
            .unwrap_or_default(),
    }
}

fn agent_display_label(id: &str) -> &'static str {
    match id {
        CoreAgentId::CLAUDE_CODE => "Claude Code",
        CoreAgentId::CODEX => "Codex",
        CoreAgentId::OPEN_CODE => "OpenCode",
        CoreAgentId::PI => "pi",
        CoreAgentId::CURSOR => "Cursor",
        CoreAgentId::GROK_BUILD => "Grok Build",
        // Core only ever hands back the six harnesses above.
        _ => "unknown",
    }
}

/// Desktop's `scope` string: "global" | "project" | "plugin" | "parked".
fn scope_from_core(root: &RootRef) -> String {
    match root.kind {
        RootKind::PluginCache(_) => "plugin".to_string(),
        RootKind::Parked => "parked".to_string(),
        _ => match &root.scope {
            RootScope::Global => "global".to_string(),
            RootScope::Project(_) => "project".to_string(),
        },
    }
}

fn project_path_from_core(root: &RootRef) -> Option<String> {
    match &root.scope {
        RootScope::Global => None,
        RootScope::Project(project) => Some(project.0.to_string_lossy().to_string()),
    }
}

fn parked_origin_from_core(origin: &RootRef) -> ParkedOrigin {
    ParkedOrigin {
        kind: match &origin.kind {
            RootKind::Harness(folder) => folder.agent().to_string(),
            _ => "universal".to_string(),
        },
        scope: match &origin.scope {
            RootScope::Global => "global".to_string(),
            RootScope::Project(_) => "project".to_string(),
        },
        project_path: project_path_from_core(origin),
    }
}

fn disabled_by_from_core(by: skill_studio_core::harness::DisabledBy) -> DisabledBy {
    use skill_studio_core::harness::DisabledBy as Core;
    match by {
        Core::StudioMoved => DisabledBy::StudioMoved,
        Core::CodexConfig => DisabledBy::CodexConfig,
        Core::OpencodePermission => DisabledBy::OpencodePermission,
        Core::ClaudeLinkRemoved => DisabledBy::ClaudeLinkRemoved,
        Core::ClaudeSkillOverrides => DisabledBy::ClaudeSkillOverrides,
        Core::PiSettings => DisabledBy::PiSettings,
        Core::GrokConfig => DisabledBy::GrokConfig,
    }
}

fn setting_of(agent: &CoreAgentId) -> Option<DisabledBy> {
    match agent.as_str() {
        CoreAgentId::CODEX => Some(DisabledBy::CodexConfig),
        CoreAgentId::OPEN_CODE => Some(DisabledBy::OpencodePermission),
        CoreAgentId::GROK_BUILD => Some(DisabledBy::GrokConfig),
        _ => None,
    }
}

fn deployment_from_core(dto: &DeploymentDto) -> Deployment {
    let agent = agent_label_from_core(&dto.root, dto.harness.as_ref());
    // Typed frontmatter, not the stringified `frontmatter_fields`: the two
    // disagree when the typed parse fails (a quoted `"true"`, an unrelated
    // malformed key), and a deployment whose SKILL.md does not parse has
    // always read as `Both` - the snapshot-level policy in `skill_refresh`
    // is the one that works from strings.
    let disable_model = dto
        .frontmatter
        .as_ref()
        .and_then(|f| f.disable_model_invocation);
    let user_invocable = dto.frontmatter.as_ref().and_then(|f| f.user_invocable);
    let claude_plugin_disabled = dto
        .plugin
        .as_ref()
        .is_some_and(|p| p.enabled == Some(false));
    let disabled_by = dto
        .disabled_by
        .map(disabled_by_from_core)
        .or(claude_plugin_disabled.then_some(DisabledBy::ClaudePluginDisabled))
        .or_else(|| {
            // The scan names a plugin copy's own agent as a reader.
            let owner = dto.harness.as_ref()?;
            dto.disabled_readers
                .contains(owner)
                .then(|| setting_of(owner))?
        });
    Deployment {
        id: dto.id.as_str().to_string(),
        reported_source: dto.reported_source,
        destination: destination_from_core(dto.destination),
        owner_kind: owner_kind_from_core(dto.owner_kind),
        owner_id: dto.owner_id.as_ref().map(|id| id.as_str().to_string()),
        mutability: mutability_from_core(dto.mutability),
        backing: backing_from_core(dto.backing),
        plugin: dto.plugin.as_ref().map(|source| PluginInfo {
            name: source.plugin.clone(),
            version: source.version.clone(),
            harness: agent.clone(),
            marketplace: source.marketplace.clone(),
            id: format!("{}@{}", source.plugin, source.marketplace),
        }),
        scope: scope_from_core(&dto.root),
        path: dto.path.to_string_lossy().to_string(),
        is_symlink: dto.is_symlink,
        symlink_target: dto
            .link_target
            .as_ref()
            .map(|p| p.to_string_lossy().to_string()),
        symlink_is_broken: dto.symlink_is_broken,
        symlink_error: dto.symlink_error.clone(),
        project_path: project_path_from_core(&dto.root),
        resolved_path: dto
            .resolved_path
            .as_ref()
            .map(|p| p.to_string_lossy().to_string()),
        content_hash: dto.content_hash.clone(),
        disabled: disabled_by.is_some(),
        disabled_by,
        disabled_readers: dto
            .disabled_readers
            .iter()
            .filter(|reader| Some(*reader) != dto.harness.as_ref())
            .map(|reader| reader.as_str().to_string())
            .collect(),
        agent_settings: dto.agent_settings.clone(),
        codex_implicit_invocation: None,
        shared_via_whole_dir_link: dto.shared_via_whole_dir_link,
        spec_violations: dto.spec_violations.clone(),
        invocation: invocation_policy_from(disable_model, user_invocable).0,
        parked_origin: dto.parked_origin.as_ref().map(parked_origin_from_core),
        agent,
    }
}

/// Build a fresh `InstalledSkill`, seeding metadata from the lock file entry
/// when one exists for this skill name, or generic "local directory"
/// metadata otherwise.
fn new_installed_skill(
    name: &str,
    lock: &SkillLockFile,
    source_kind: SourceKind,
) -> InstalledSkill {
    let (source, source_type, source_url, skill_path, installed_at, updated_at) =
        match lock.skills.get(name) {
            Some(entry) => (
                entry.source.clone(),
                entry.source_type.clone(),
                Some(entry.source_url.clone()),
                entry.skill_path.clone(),
                entry.installed_at.clone(),
                Some(entry.updated_at.clone()),
            ),
            None => (
                "local".to_string(),
                "directory".to_string(),
                None,
                None,
                String::new(),
                None,
            ),
        };

    InstalledSkill {
        name: name.to_string(),
        source,
        source_type,
        source_url,
        skill_path,
        installed_at,
        updated_at,
        has_update: false,
        update_owner_ids: Vec::new(),
        update_owners: Vec::new(),
        update_commit: None,
        update_commit_at: None,
        source_kind,
        deployments: Vec::new(),
        exceptions: Vec::new(),
        has_spec: false,
        description: None,
        spec_violations: Vec::new(),
        skill_md_tokens: 0,
        description_tokens: 0,
        folder_bytes: 0,
        file_count: 0,
        content_hash: String::new(),
        content_hashes: Vec::new(),
        modified_at: None,
        frontmatter_fields: std::collections::BTreeMap::new(),
        folder_truncated: false,
        fork: None,
        parked: false,
        parked_at: None,
        invocation: crate::skills::frontmatter::InvocationPolicy::Both,
        health: SkillHealth::no_folder(),
    }
}

/// Merge core's scan Inventory by name into one `InstalledSkill` per skill,
/// with one Deployment per `DeploymentDto`. Every deployment-level fact
/// (identity, destination, owner, mutability, backing, content facts) comes
/// straight from core's `scan`; this only aggregates by name (`source_kind`
/// precedence, deduped violations/hashes, first-readable-wins aggregate
/// facts), seeds from the lock entry, keeps lock-only skills (in the lock
/// file, not found by scan) with empty deployments and `source_kind`
/// skills-sh, and resolves the one identity core's DTO omits: the target id
/// of a `LinkedTo` backing relationship (see `resolve_linked_backing_ids`).
pub fn assemble_installed_skills(
    core_skills: &[InstalledSkillDto],
    lock: &SkillLockFile,
    lock_only: &[LockOnlySkill],
) -> Vec<InstalledSkill> {
    let mut by_name: HashMap<String, InstalledSkill> = HashMap::new();
    let health = inventory_health(core_skills, &HarnessCatalog::builtin());
    let mut health_by_name: HashMap<&str, SkillHealth> = HashMap::new();
    for (core_skill, health) in core_skills.iter().zip(health) {
        match health_by_name.entry(core_skill.name.0.as_str()) {
            std::collections::hash_map::Entry::Vacant(slot) => {
                slot.insert(health);
            }
            std::collections::hash_map::Entry::Occupied(mut slot) => {
                let merged = slot.get_mut();
                merged.problems.extend(health.problems);
                merged.readers.extend(health.readers);
            }
        }
    }

    for core_skill in core_skills {
        let name = &core_skill.name.0;
        for deployment_dto in &core_skill.deployments {
            let source_kind = deployment_dto.source_kind;
            let record = by_name
                .entry(name.clone())
                .or_insert_with(|| new_installed_skill(name, lock, source_kind));

            if source_kind < record.source_kind {
                record.source_kind = source_kind;
            }
            for violation in &deployment_dto.spec_violations {
                if !record.spec_violations.contains(violation) {
                    record.spec_violations.push(violation.clone());
                }
            }
            if !deployment_dto.content_hash.is_empty()
                && !record.content_hashes.contains(&deployment_dto.content_hash)
            {
                record
                    .content_hashes
                    .push(deployment_dto.content_hash.clone());
            }

            // Aggregate facts come from the first deployment whose content
            // was actually readable (non-empty hash), not the first by
            // order: a broken symlink deployment seen before a valid one
            // must not blank out the skill's real hash/tokens/etc.
            if !deployment_dto.content_hash.is_empty() && record.content_hash.is_empty() {
                record.skill_md_tokens = deployment_dto.skill_md_tokens;
                record.description_tokens = deployment_dto.description_tokens;
                record.folder_bytes = deployment_dto.folder_bytes;
                record.file_count = deployment_dto.file_count;
                record.content_hash.clone_from(&deployment_dto.content_hash);
                record.modified_at = deployment_dto.modified_at.map(|t| t.to_rfc3339());
                record.frontmatter_fields = deployment_dto.frontmatter_fields.clone();
                record.folder_truncated = deployment_dto.folder_truncated;
                record.has_spec = deployment_dto.has_spec;
                record.description = deployment_dto
                    .frontmatter
                    .as_ref()
                    .and_then(|f| f.description.clone());
            }

            record
                .deployments
                .push(deployment_from_core(deployment_dto));
        }
        if let Some(record) = by_name.get_mut(name) {
            record.exceptions.clone_from(&core_skill.exceptions);
        }
    }

    // Keep lock-file entries that weren't found on disk (e.g. deployed to an
    // agent we don't scan, or removed manually without updating the lock).
    for name in lock.skills.keys() {
        by_name
            .entry(name.clone())
            .or_insert_with(|| new_installed_skill(name, lock, SourceKind::SkillsSh));
    }

    // A lock entry in any scope (a project's lock too) whose folder is gone:
    // the scan's `lock_only`, the same list the CLI and MCP warn about.
    for entry in lock_only {
        by_name
            .entry(entry.name.0.clone())
            .or_insert_with(|| new_installed_skill(&entry.name.0, lock, SourceKind::SkillsSh));
    }

    let mut skills: Vec<InstalledSkill> = by_name.into_values().collect();
    for skill in &mut skills {
        if let Some(health) = health_by_name.remove(skill.name.as_str()) {
            skill.health = health;
        }
        let missing_folder = lock_only.iter().any(|entry| entry.name.0 == skill.name);
        if missing_folder
            && !skill
                .health
                .problems
                .iter()
                .any(|problem| problem.code == ProblemCode::NoFolder)
        {
            skill
                .health
                .problems
                .extend(SkillHealth::no_folder().problems);
        }
    }
    resolve_linked_backing_ids(&mut skills);
    // HashMap order is random per process; a stable name order keeps every
    // list (Home updates, Skills) from reshuffling between rescans.
    skills.sort_by(|a, b| a.name.cmp(&b.name));
    skills
}

/// Keeps each skill's core health in step with its copies after the snapshot
/// changes without a full scan (a surgical patch, a reconcile of a few
/// names): a problem about a copy the skill no longer has goes, a broken-link
/// problem goes once its copy is no longer broken, and a root link stays one
/// problem, on the first skill by name that has it. The next full scan
/// replaces all of it with fresh core health.
pub fn settle_snapshot_health(skills: &mut [InstalledSkill]) {
    let mut seen_roots: std::collections::BTreeSet<String> = std::collections::BTreeSet::new();
    let mut order: Vec<usize> = (0..skills.len()).collect();
    order.sort_by(|&a, &b| skills[a].name.cmp(&skills[b].name));
    for index in order {
        let skill = &mut skills[index];
        let deployments = &skill.deployments;
        let find = |id: &DeploymentId| deployments.iter().find(|d| d.id == id.as_str());
        skill.health.problems.retain(|problem| {
            let copy = problem.copy.as_ref().map(&find);
            if matches!(copy, Some(None))
                || problem
                    .other_copy
                    .as_ref()
                    .is_some_and(|id| find(id).is_none())
            {
                return false;
            }
            match problem.code {
                ProblemCode::BrokenLink => copy.flatten().is_some_and(|d| d.symlink_is_broken),
                ProblemCode::LinkedRoot => seen_roots.insert(problem.message.clone()),
                _ => true,
            }
        });
    }
}

/// Fills in the target id `backing_from_core` left blank for every `LinkedTo`
/// deployment, by matching its resolved path against the Universal canonical
/// deployment for the same skill/scope/project. Owner identity and
/// mutability are not touched here - core's `propagate_verified_linked_owners`
/// (`ops.rs`) already corrected those before this DTO left `scan`, so redoing
/// that pass here would be redundant.
fn resolve_linked_backing_ids(skills: &mut [InstalledSkill]) {
    let canonical_owners: Vec<_> = skills
        .iter()
        .flat_map(|skill| {
            skill
                .deployments
                .iter()
                .filter(|deployment| {
                    deployment.destination == SkillDestination::Universal
                        && matches!(deployment.backing, BackingRelationship::Canonical)
                })
                .map(move |deployment| {
                    (
                        deployment.id.clone(),
                        (
                            skill.name.clone(),
                            deployment
                                .resolved_path
                                .clone()
                                .unwrap_or_else(|| deployment.path.clone()),
                            deployment.scope.clone(),
                            deployment.project_path.clone(),
                        ),
                    )
                })
        })
        .collect();

    for skill in skills {
        for deployment in &mut skill.deployments {
            if !matches!(deployment.backing, BackingRelationship::LinkedTo { .. }) {
                continue;
            }
            let Some(linked_resolved_path) = deployment.resolved_path.as_deref() else {
                continue;
            };
            let mut matches = canonical_owners.iter().filter(|(_, owner)| {
                let (name, canonical_resolved_path, scope, project_path) = owner;
                skill.name == *name
                    && deployment.scope == *scope
                    && deployment.project_path == *project_path
                    && Path::new(linked_resolved_path) == Path::new(canonical_resolved_path)
            });
            let Some((canonical_id, _)) = matches.next() else {
                continue;
            };
            if matches.next().is_some() {
                continue;
            }
            deployment.backing = BackingRelationship::LinkedTo {
                deployment_id: canonical_id.clone(),
            };
        }
    }
}
