//! Emits the JSON Schema for the desktop's Tauri wire types to stdout - the
//! source `npm run types:generate` (apps/desktop/package.json) feeds into
//! `json-schema-to-typescript` to produce `packages/lib/src/skill-types.generated.ts`.
//! See that file's header, and `docs/spec-core-primitives.md` section 10's
//! PR 3 row, for why generation replaces the old hand-written skill-types.ts.
//!
//! `WireTypes` exists only to give `schemars` one root whose fields pull in
//! every DTO an IPC command returns or accepts, via schemars' own reachable-type
//! walk - it is never constructed and is filtered out of the generated output.
use schemars::generate::SchemaSettings;
use schemars::JsonSchema;
use skill_studio_core::dto::{
    CommandHealth, DoctorReport, FixSkillOutcome, InstallPreferences, ParkCheck, ParkOutcome,
    RemoveOutcome, UnparkOutcome, UpdateAllOutcome, UpdateOutcome,
};
use skill_studio_core::harness::HarnessReport;
use skill_studio_core::skill_uses::{InvocationHeatmap, SkillInvocation, SkillTrigger};
use skill_studio_core::tracked_projects::TrackedProjects;
use skill_studio_lib::skills::add_method_defaults::AddMethodDefaults;
use skill_studio_lib::skills::agents::AgentTarget;
use skill_studio_lib::skills::github_skill_listing::GithubSkillListing;
use skill_studio_lib::skills::harness_first_run::HarnessesChoice;
use skill_studio_lib::skills::skill_create::{
    CreatePastedSkillRequest, PastedSkillCheck, PastedSkillDraft,
};
use skill_studio_lib::skills::skill_dto::{
    AddSkillOutcome, AddSkillRequest, AddSkillResult, AddSkillsRequest, BulkTargetResult,
    InstallCount, InstallCountKey, InstallResult, LifecycleTarget, LocalEditsDto,
    PaginatedSkillsResponse, SkillDetails, SkillEventDto, SkillsShAccessInfo,
};
use skill_studio_lib::skills::skill_fork::PullResult;
use skill_studio_lib::skills::skill_fork_registry::{ForkRecord, PackMember};
use skill_studio_lib::skills::skill_frontmatter_repair::FrontmatterRepairPreview;
use skill_studio_lib::skills::skill_invocation::InvocationTarget;
use skill_studio_lib::skills::skill_project_folders::{ProjectFolder, ProjectFolderSource};
use skill_studio_lib::skills::skill_refresh::{DiscoverySourceSetting, SkillSnapshot};

#[derive(JsonSchema)]
#[allow(dead_code)]
struct WireTypes {
    extras_report: skill_studio_core::extras::ExtrasReport,
    listing_report: skill_studio_core::listing_visibility::ListingReport,
    listing_request: skill_studio_core::listing_visibility::ListingRequest,
    usage_answer: skill_studio_core::agent::usage::UsageAnswer,
    skill_sessions_report: skill_studio_core::skill_sessions::SkillSessionsReport,
    skill_sessions_request: skill_studio_core::skill_sessions::SkillSessionsRequest,
    extras_request: skill_studio_core::extras::ExtrasRequest,
    review_request: skill_studio_core::review::ReviewRequest,
    review_outcome: skill_studio_core::review::ReviewOutcome,
    review_due_report: skill_studio_core::review::ReviewDueReport,
    invocation_request: skill_studio_core::ops_invocation::InvocationRequest,
    invocation_report: skill_studio_core::ops_invocation::InvocationReport,
    skill_snapshot: SkillSnapshot,
    background_status: skill_studio_lib::skills::background_work::BackgroundStatus,
    agent_target: AgentTarget,
    add_method_defaults: AddMethodDefaults,
    paginated_skills_response: PaginatedSkillsResponse,
    skill_details: SkillDetails,
    install_count_key: InstallCountKey,
    install_count: InstallCount,
    skills_sh_access_info: SkillsShAccessInfo,
    install_result: InstallResult,
    add_skill_request: AddSkillRequest,
    add_skills_request: AddSkillsRequest,
    add_skill_outcome: AddSkillOutcome,
    add_skill_result: AddSkillResult,
    pasted_skill_draft: PastedSkillDraft,
    pasted_skill_check: PastedSkillCheck,
    create_pasted_skill_request: CreatePastedSkillRequest,
    github_skill_listing: GithubSkillListing,
    fork_record: ForkRecord,
    pull_result: PullResult,
    frontmatter_repair_preview: FrontmatterRepairPreview,
    invocation_heatmap: InvocationHeatmap,
    skill_event: SkillEventDto,
    pack_member: PackMember,
    pack_list_request: skill_studio_core::pack::PackListRequest,
    pack_report: skill_studio_core::pack::PackReport,
    pack_restore_request: skill_studio_core::pack_restore::PackRestoreRequest,
    pack_add_request: skill_studio_core::pack_action::PackAddRequest,
    pack_update_request: skill_studio_core::pack_action::PackUpdateRequest,
    pack_remove_request: skill_studio_core::pack_action::PackRemoveRequest,
    pack_switch_source_request: skill_studio_core::pack_action::PackSwitchSourceRequest,
    pack_action_report: skill_studio_core::pack_action::PackActionReport,
    pack_export_request: skill_studio_core::pack_export::PackExportRequest,
    pack_export_report: skill_studio_core::pack_export::PackExportReport,
    skill_invocation: SkillInvocation,
    skill_trigger: SkillTrigger,
    lifecycle_target: LifecycleTarget,
    tracked_projects: TrackedProjects,
    discovery_source_setting: DiscoverySourceSetting,
    project_folder: ProjectFolder,
    project_folder_source: ProjectFolderSource,
    command_health: CommandHealth,
    install_preferences: InstallPreferences,
    harness_report: HarnessReport,
    harnesses_choice: HarnessesChoice,
    fix_skill_outcome: FixSkillOutcome,
    park_outcome: ParkOutcome,
    batch_park_request: skill_studio_core::dto::BatchParkRequest,
    batch_park_outcome: skill_studio_core::dto::BatchParkOutcome,
    batch_unpark_outcome: skill_studio_core::dto::BatchUnparkOutcome,
    park_check: ParkCheck,
    unpark_outcome: UnparkOutcome,
    split_outcome: skill_studio_core::dto::SplitOutcome,
    split_copy: skill_studio_core::dto::SplitCopy,
    agent_off_outcome: skill_studio_core::dto::AgentOffOutcome,
    agent_off_check: skill_studio_core::dto::AgentOffCheck,
    agent_on_outcome: skill_studio_core::dto::AgentOnOutcome,
    remove_outcome: RemoveOutcome,
    update_outcome: UpdateOutcome,
    update_all_outcome: UpdateAllOutcome,
    doctor_report: DoctorReport,
    bulk_target_result: BulkTargetResult,
    local_edits: LocalEditsDto,
    invocation_target: InvocationTarget,
}

// This bin's entire job is writing the generated schema JSON to stdout for
// `npm run types:generate` to pipe onward, so `print_stdout` doesn't apply,
// and a malformed schema is a build-time bug worth panicking on immediately.
#[allow(clippy::print_stdout, clippy::unwrap_used)]
fn main() {
    if std::env::args().nth(1).as_deref() == Some("--harness-catalog") {
        let rows: Vec<_> = skill_studio_core::harness::BUILTIN_HARNESSES.iter().map(|row| {
            let agent = row.agent;
            let id = agent.cli_name();
            serde_json::json!({
                "verifiedVisibility": row.visibility,
                "mcpConnect": skill_studio_lib::skills::skill_mcp_connect::supports_mcp_connection(id),
                "id": id, "label": agent.display_name(),
                "folder": { "global": format!("~/{}", agent.global_path()), "project": agent.project_path() },
                "readsSharedFolder": row.facts().reads_universal_root.is_yes(),
                // The agents whose own global folder this agent reads too.
                "readsFoldersOf": row.facts().roots.iter()
                    .filter(|root| root.role == skill_studio_core::harness::RootRole::CrossHarness
                        && root.level == skill_studio_core::harness::ScopeLevel::Global)
                    .filter_map(|root| skill_studio_core::harness::BUILTIN_HARNESSES.iter()
                        .find(|owner| owner.agent.global_path() == root.relative_path)
                        .map(|owner| owner.agent.cli_name()))
                    .collect::<Vec<_>>(),
                "supportsInstall": row.supports_install(),
                "linksIntoOwnFolder": row.links_into_own_folder(),
                "usageReader": skill_studio_host::has_usage_reader(id),
                "projectDiscovery": skill_studio_host::discovery_harnesses().any(|source| source == id),
            })
        }).collect();
        println!("{}", serde_json::to_string(&rows).unwrap());
        return;
    }

    // `for_serialize()` makes `required` reflect what the Rust side actually
    // writes to the wire (every field lacking `skip_serializing_if` is always
    // present), not what `#[serde(default)]` would tolerate on the way back
    // in - schemars' default `Contract::Deserialize` schema marks any
    // `#[serde(default)]` field optional even though it's never omitted by
    // `serde_json::to_string`, which produced a stream of spurious `field?:`
    // types (and `T | undefined` for `Option<T>` fields) in the generated
    // TypeScript.
    let settings = SchemaSettings::default().for_serialize();
    let schema = settings
        .into_generator()
        .into_root_schema_for::<WireTypes>();
    println!("{}", serde_json::to_string_pretty(&schema).unwrap());
}
