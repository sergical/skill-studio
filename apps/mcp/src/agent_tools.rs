//! The schema 2 read tools: `overview`, `skills`, `skill`, `skill_lists`,
//! `extras`, `usage`, `history`, `packs` and `check_updates`
//! (docs/spec-agent-surface.md). They answer with the lean schema 2 answer
//! that `skill_studio_core::agent` builds: `untrusted` first, the result's
//! fields, `page` only when a list was cut, errors as
//! `{error: {code, message, fix?}}`, and scope and correlation id in
//! `_meta`. This adapter only wires: the host gathers, the core builds.
//!
//! A read that meets a running change waits the scope's read wait (2 s),
//! then reads anyway and answers `partial: true` with a note, instead of
//! `scope_busy` (`skill_studio_host::read_through_lease`).
//!
//! The writes that apply at once (`park`, `unpark`) and `undo` answer with
//! the shared [`WriteAnswer`]: what changed, and one `undo` handle for the
//! whole call.

use std::sync::Arc;

use rmcp::handler::server::wrapper::Parameters;
use rmcp::model::{CallToolResult, MetaObject};
use rmcp::service::RequestContext;
use rmcp::{schemars, tool, tool_router, RoleServer};
use skill_studio_core::agent::agent_answer::{
    agent_answer, agent_error_payload, agent_output_schema, fold_error_path, AnswerMeta,
    AnswerScope,
};
use skill_studio_core::agent::agent_writes::{AgentWriteRequest, SetModeRequest};
use skill_studio_core::agent::check_updates::{CheckUpdatesAnswer, CheckUpdatesRequest};
use skill_studio_core::agent::export_pack::{export_pack, ExportPackAnswer, ExportPackRequest};
use skill_studio_core::agent::extras_list::{ExtrasAnswer, ExtrasListRequest};
use skill_studio_core::agent::history::{HistoryAnswer, HistoryRequest};
use skill_studio_core::agent::install_skills::InstallSkillsRequest;
use skill_studio_core::agent::overview::{OverviewAnswer, OverviewRequest};
use skill_studio_core::agent::packs::{PacksAnswer, PacksRequest};
use skill_studio_core::agent::skill_detail::{SkillAnswer, SkillRequest};
use skill_studio_core::agent::skill_lists::{SkillListsAnswer, SkillListsRequest};
use skill_studio_core::agent::skill_writes::{FixRequest, SetReviewRequest, SplitSkillsRequest};
use skill_studio_core::agent::skills_list::{SkillsAnswer, SkillsRequest};
use skill_studio_core::agent::update_skills::UpdateSkillsRequest;
use skill_studio_core::agent::usage::{UsageActions, UsageAnswer, UsageRequest};
use skill_studio_core::agent::writes::{
    RemovePackRequest, RemoveSkillsRequest, SkillsWriteRequest, UndoRequest, WriteAnswer,
    WriteOptions,
};
use skill_studio_core::agent::{AnswerDetail, AnswerPayload};
use skill_studio_core::dry_run::run_write;
use skill_studio_core::identity::CorrelationId;
use skill_studio_core::ops::{Operation, Outcome};
use skill_studio_core::ports::{CancelToken, NeverCancel, OpContext, Runtime};
use skill_studio_core::view::ViewRequest;
use skill_studio_core::{CoreError, RuntimeScope};

use skill_studio_host::read_through_lease::{DryRunLeases, ReadThroughLeases, BUSY_READ_NOTE};

use crate::{
    build_runtime, read_scan_memo, scope, with_tool_progress, LookupCancellation, SkillStudioServer,
};

/// `_meta` of the `overview` tool: Claude Code loads its definition at
/// start instead of on a tool search, since every job starts there.
fn always_load_meta() -> MetaObject {
    let mut meta = serde_json::Map::new();
    meta.insert("anthropic/alwaysLoad".into(), true.into());
    MetaObject(meta)
}

fn output_schema<T: AnswerPayload>() -> Arc<serde_json::Map<String, serde_json::Value>> {
    Arc::new(agent_output_schema::<T>())
}

/// Keep shared types and state names without repeating the CLI's explanations.
fn omit_docs(value: &mut serde_json::Value) {
    match value {
        serde_json::Value::Object(fields) => {
            if fields
                .get("description")
                .is_some_and(serde_json::Value::is_string)
            {
                fields.remove("description");
            }
            fields.values_mut().for_each(omit_docs);
        }
        serde_json::Value::Array(items) => items.iter_mut().for_each(omit_docs),
        _ => {}
    }
}

/// Keep the existing usage fields at the top level. The action report
/// shares `window.days` and adds the number of undated attempts.
fn usage_output_schema() -> Arc<JsonObject> {
    use serde_json::Value;
    let mut schema = super::inline_schema_refs(&agent_output_schema::<UsageAnswer>());
    let mut actions = super::inline_schema_refs(&agent_output_schema::<UsageActions>());
    if let (Some(Value::Object(fields)), Some(Value::Object(extra))) =
        (schema.get_mut("properties"), actions.remove("properties"))
    {
        for (key, mut field) in extra {
            omit_docs(&mut field);
            if key == "window" {
                fields["window"]["properties"]["undated"] = field["properties"]["undated"].take();
            } else {
                fields.entry(key).or_insert(field);
            }
        }
    }
    Arc::new(schema)
}

fn compact_output_schema<T: AnswerPayload>() -> Arc<JsonObject> {
    let mut schema = agent_output_schema::<T>();
    if let Some(defs) = schema.get_mut("$defs") {
        for name in [
            "PackKind",
            "RemoteState",
            "PackOriginal",
            "RestoreCapability",
            "DriftState",
            "HistoryChange",
            "EventId",
            "Currency",
            "SkillVersion",
            "UpdateRow",
        ] {
            if let Some(def) = defs.get_mut(name) {
                omit_docs(def);
            }
        }
    }
    Arc::new(schema)
}

/// Writes never page. Each tool already describes the write.
fn write_output_schema<T: AnswerPayload>() -> JsonObject {
    let mut schema = agent_output_schema::<T>();
    schema.remove("title");
    schema.remove("description");
    if let Some(properties) = schema
        .get_mut("properties")
        .and_then(serde_json::Value::as_object_mut)
    {
        properties.remove("page");
    }
    schema
}

/// The shared write answer's schema with only the fields this tool fills.
fn write_schema(fields: &[&str]) -> Arc<JsonObject> {
    let mut schema = write_output_schema::<WriteAnswer>();
    if let Some(properties) = schema
        .get_mut("properties")
        .and_then(serde_json::Value::as_object_mut)
    {
        properties.retain(|name, _| match name.as_str() {
            "left" | "open_sessions" | "warnings" | "skipped" | "skipped_total" | "up_to_date" => {
                fields.contains(&name.as_str())
            }
            _ => true,
        });
    }
    // The rows are still a `$ref` here; the server inlines it when it lists tools.
    if let Some(rows) = schema
        .get_mut("$defs")
        .and_then(|defs| defs.pointer_mut("/Change/properties"))
        .and_then(serde_json::Value::as_object_mut)
    {
        rows.retain(|name, _| name == "skill" || fields.contains(&name.as_str()));
    }
    Arc::new(schema)
}

/// The DTOs also document the Rust implementation. Keep the choices and
/// file constraints, without sending the implementation notes to the model.
fn install_input_schema() -> Arc<JsonObject> {
    let mut schema = input_schema::<InstallSkillsRequest>();
    if let Some(defs) = Arc::make_mut(&mut schema)
        .get_mut("$defs")
        .and_then(serde_json::Value::as_object_mut)
    {
        for name in [
            "InstallMethod",
            "InstallLinkMode",
            "SkillDestination",
            "InstallFile",
        ] {
            if let Some(def) = defs
                .get_mut(name)
                .and_then(serde_json::Value::as_object_mut)
            {
                def.remove("description");
            }
        }
    }
    schema
}

/// Install and remove continue after a failed group. Only install
/// reports already-present skills as unchanged.
fn batch_schema(included: &[&str]) -> Arc<JsonObject> {
    let mut schema = write_schema(included);
    if let Some(fields) = Arc::make_mut(&mut schema)
        .get_mut("properties")
        .and_then(serde_json::Value::as_object_mut)
    {
        if !included.contains(&"unchanged") {
            fields.remove("unchanged");
        }
        fields.remove("not_tried");
        if let Some(failed) = fields.get_mut("failed") {
            failed["description"] =
                "First failure. Other failures appear in warnings. Undo covers all changes.".into();
        }
    }
    schema
}

/// The cancel token of a call that may wait on a source, else none.
pub(crate) fn call_cancel(context: &RequestContext<RoleServer>) -> Arc<dyn CancelToken> {
    context
        .extensions
        .get::<Arc<LookupCancellation>>()
        .map_or_else(
            || Arc::new(NeverCancel) as Arc<dyn CancelToken>,
            |cancel| cancel.clone() as Arc<dyn CancelToken>,
        )
}

/// Runs one schema 2 read: builds a fresh `Runtime` whose shared leases
/// read through a running change, calls `read`, and turns its result or
/// error into the answer, with the same compact JSON as the text block for
/// clients that show only text.
#[allow(clippy::too_many_arguments)]
fn run_agent_read<T: AnswerPayload>(
    tool: &'static str,
    operation: Operation,
    with_history: bool,
    view: &ViewRequest,
    detail: AnswerDetail,
    query_seed: &impl serde::Serialize,
    cancel: Arc<dyn CancelToken>,
    read: impl FnOnce(&Runtime, &OpContext) -> Result<T, CoreError>,
) -> CallToolResult {
    run_agent_call(
        tool,
        operation,
        Access::Read {
            with_history,
            project: None,
        },
        view,
        detail,
        query_seed,
        cancel,
        read,
    )
}

/// Whether a call reads (through a running change) or writes.
#[derive(Clone, Copy)]
enum Access<'a> {
    Read {
        with_history: bool,
        project: Option<&'a std::path::Path>,
    },
    Write(Option<&'a std::path::Path>),
}

/// Runs one schema 2 write on a fresh `Runtime` with the history open and
/// the usual exclusive leases. A call whose answer reports a change counts as
/// one use of the feature `operation` names.
fn run_agent_write(
    tool: &'static str,
    operation: Operation,
    detail: AnswerDetail,
    project: Option<&std::path::Path>,
    write: impl FnOnce(&Runtime, &OpContext) -> Result<WriteAnswer, CoreError>,
) -> CallToolResult {
    run_agent_call(
        tool,
        operation,
        Access::Write(project),
        &ViewRequest::default(),
        detail,
        &(),
        Arc::new(NeverCancel),
        |rt, ctx| {
            let result = write(rt, ctx);
            if WriteAnswer::reports_change(&result) {
                skill_studio_host::telemetry::record_feature_used(operation);
            }
            result
        },
    )
}

#[allow(clippy::too_many_arguments)]
fn run_agent_call<T: AnswerPayload>(
    tool: &'static str,
    operation: Operation,
    access: Access<'_>,
    view: &ViewRequest,
    detail: AnswerDetail,
    query_seed: &impl serde::Serialize,
    cancel: Arc<dyn CancelToken>,
    call: impl FnOnce(&Runtime, &OpContext) -> Result<T, CoreError>,
) -> CallToolResult {
    let correlation_id = CorrelationId(ulid::Ulid::generate().to_string());
    let (mut runtime_scope, lease_root) = scope::resolve();
    let (with_history, project) = match access {
        Access::Read {
            with_history,
            project,
        } => (with_history, project),
        Access::Write(project) => (true, project),
    };
    if let Some(path) = project {
        scope::add_project(&mut runtime_scope, path);
    }
    let answer = match build_runtime(operation, with_history, &runtime_scope, lease_root.clone()) {
        Ok(mut rt) => {
            let leases = Arc::new(ReadThroughLeases::new(rt.ports.leases.clone(), lease_root));
            if matches!(access, Access::Read { .. }) {
                rt.ports.leases = leases.clone();
                rt.ports.scan_memo = Some(read_scan_memo());
            }
            let meta = AnswerMeta {
                correlation_id: correlation_id.0.clone(),
                scope: AnswerScope::of(&rt.scope.effective()),
            };
            let ctx = OpContext::with_cancel(correlation_id, cancel);
            let result = call(&rt, &ctx)
                .map(|mut payload| {
                    if leases.met_busy() {
                        payload.mark_partial(BUSY_READ_NOTE.to_owned());
                    }
                    payload
                })
                .map_err(|mut error| {
                    // Planning can fail after session-start reconcile recorded
                    // folder warnings; attach them before the answer is built.
                    let warnings = ctx.take_warnings();
                    if !warnings.is_empty() {
                        let joined = warnings.join("\n");
                        error.detail = Some(match error.detail.take() {
                            Some(existing) if !existing.is_empty() => {
                                format!("{joined}\n{existing}")
                            }
                            _ => joined,
                        });
                    }
                    fold_error_path(error, &rt.scope)
                });
            agent_answer(result, view, detail, &(tool, query_seed), &meta)
        }
        Err(error) => {
            skill_studio_host::telemetry::record_early_refusal(
                skill_studio_host::telemetry::Surface::Mcp,
                operation,
                &correlation_id,
                error.code,
            );
            return refuse(error, detail, correlation_id, runtime_scope);
        }
    };
    tool_result(answer)
}

/// The answer of a call refused before its operation started.
pub(crate) fn refuse(
    error: CoreError,
    detail: AnswerDetail,
    correlation_id: CorrelationId,
    runtime_scope: RuntimeScope,
) -> CallToolResult {
    let error = fold_error_path(error, &runtime_scope);
    let meta = AnswerMeta {
        correlation_id: correlation_id.0,
        scope: AnswerScope {
            id: skill_studio_core::ScopeId::for_canonical_home(&runtime_scope.home_root),
            kind: runtime_scope.kind,
            home: runtime_scope.home_root,
        },
    };
    tool_result(skill_studio_core::agent::AgentAnswer {
        structured: agent_error_payload(&error, detail, &meta.correlation_id),
        meta: meta.to_json(),
        is_error: true,
    })
}

fn tool_result(answer: skill_studio_core::agent::AgentAnswer) -> CallToolResult {
    let meta = match answer.meta {
        serde_json::Value::Object(meta) => Some(MetaObject(meta)),
        _ => None,
    };
    let result = if answer.is_error {
        super::tool_error(answer.structured)
    } else {
        CallToolResult::structured(answer.structured)
    };
    result.with_meta(meta)
}

/// Keep the filter descriptions without repeating the CLI's enum docs.
fn check_updates_input_schema() -> Arc<JsonObject> {
    let mut schema = input_schema::<CheckUpdatesRequest>();
    if let Some(defs) = Arc::make_mut(&mut schema).get_mut("$defs") {
        omit_docs(defs);
    }
    schema
}

/// The published input schema of a tool, without the struct's name and
/// doc: the tool's own description says it.
fn input_schema<T: schemars::JsonSchema + std::any::Any>() -> Arc<JsonObject> {
    let mut schema = (*rmcp::handler::server::common::schema_for_type::<T>()).clone();
    schema.remove("title");
    schema.remove("description");
    Arc::new(schema)
}

type JsonObject = serde_json::Map<String, serde_json::Value>;

/// Runs a write, or its dry run when asked.
fn run_write_tool<R: WriteOptions>(
    tool: &'static str,
    operation: Operation,
    request: &R,
    project: Option<&std::path::Path>,
    write: impl FnOnce(&Runtime, &OpContext, &R) -> Result<WriteAnswer, CoreError>,
) -> CallToolResult {
    run_agent_write(tool, operation, request.detail(), project, |rt, ctx| {
        // Only a dry-run preview needs the process umask. A failed probe
        // must not block a real write to a writable destination.
        let umask = if request.dry_run() {
            skill_studio_host::process_umask()
                .map_err(|error| CoreError::io(std::env::temp_dir(), error))?
        } else {
            0
        };
        run_write(
            rt,
            ctx,
            request,
            umask,
            || Arc::new(DryRunLeases::new(scope::resolve().1)),
            write,
        )
    })
}

#[tool_router(router = agent_tool_router, vis = "pub(crate)")]
impl SkillStudioServer {
    #[tool(
        title = "Skills overview",
        description = "Start here. Overview of agent skills: counts (skills, used/unused in 30d, parked, per agent), attention (broken, warnings, updates: each skill once if any copy is behind source via gh, even if Home refuses it; excludes plugins), and up to 10 candidates per job (unused, duplicate, broken). Show suggested park call first. Inspect with skill.",
        annotations(read_only_hint = true, open_world_hint = true),
        output_schema = output_schema::<OverviewAnswer>(),
        meta = always_load_meta()
    )]
    async fn overview(
        &self,
        Parameters(req): Parameters<OverviewRequest>,
        context: RequestContext<RoleServer>,
    ) -> CallToolResult {
        let cache = scope::desktop_usage_cache();
        let cancel = call_cancel(&context);
        with_tool_progress(&context, || {
            run_agent_read(
                "overview",
                Operation::Library,
                false,
                &req.view(),
                req.detail,
                &req.detail,
                cancel,
                |rt, ctx| {
                    skill_studio_host::agent_reads::overview_answer(
                        rt,
                        ctx,
                        req.detail,
                        cache.as_deref(),
                        true,
                    )
                },
            )
        })
        .await
    }

    #[tool(
        title = "List skills",
        description = "Filter skills by name or description, agent, source, place, mode, unused days or status. Use conflicts: [] to find differing copies grouped by content, or supply names to compare. For manual vs automatic use, status: mode_mismatch checks active readers, mismatches: true includes inactive copies. Use status: review_due for overdue dates, distinct sessions and history gaps.",
        annotations(read_only_hint = true, open_world_hint = false),
        output_schema = output_schema::<SkillsAnswer>()
    )]
    async fn skills(
        &self,
        Parameters(req): Parameters<SkillsRequest>,
        context: RequestContext<RoleServer>,
    ) -> CallToolResult {
        with_tool_progress(&context, || {
            let operation = if req.conflicts.is_some() {
                Operation::DiagnoseConflict
            } else if req.mismatches {
                Operation::Invocation
            } else {
                Operation::Library
            };
            run_agent_read(
                "skills",
                operation,
                false,
                &req.view(),
                req.detail,
                &req.cursor_seed(),
                Arc::new(NeverCancel),
                |rt, ctx| {
                    skill_studio_host::agent_reads::skills_answer(
                        rt,
                        ctx,
                        &req,
                        scope::desktop_usage_cache().as_deref(),
                    )
                },
            )
        })
        .await
    }

    #[tool(
        title = "Skill details",
        description = "One skill by name or copy ref. Source, description, uses, copies with agent modes and status, fixes, review date, saved eval scores per model and last 3 changes with Undo. Known dependents and mentions span copies. Use skill_links to check reachability per agent.",
        annotations(read_only_hint = true, open_world_hint = false),
        output_schema = output_schema::<SkillAnswer>()
    )]
    async fn skill(
        &self,
        Parameters(req): Parameters<SkillRequest>,
        context: RequestContext<RoleServer>,
    ) -> CallToolResult {
        let cache = scope::desktop_usage_cache();
        with_tool_progress(&context, || {
            run_agent_read(
                "skill",
                // Opens the history to list the skill's last changes; a fixture
                // scope allows that read, as it does for `list_events`.
                Operation::ListEvents,
                true,
                &req.view(),
                req.detail,
                &(&req.name, req.detail),
                Arc::new(NeverCancel),
                |rt, ctx| {
                    skill_studio_host::agent_reads::skill_answer(
                        rt,
                        ctx,
                        &req.name,
                        req.detail,
                        cache.as_deref(),
                    )
                },
            )
        })
        .await
    }

    #[tool(
        title = "Agent skill lists",
        description = "Home skill lists by agent. See budgets, counts and cuts. Full detail includes hidden reasons and invocation mismatches. Local estimates from folders and saved sessions.",
        annotations(read_only_hint = true, open_world_hint = false),
        output_schema = output_schema::<SkillListsAnswer>()
    )]
    async fn skill_lists(
        &self,
        Parameters(req): Parameters<SkillListsRequest>,
        context: RequestContext<RoleServer>,
    ) -> CallToolResult {
        with_tool_progress(&context, || {
            run_agent_read(
                "skill_lists",
                Operation::Listing,
                false,
                &req.view(),
                req.detail,
                &req.cursor_seed(),
                Arc::new(NeverCancel),
                |rt, ctx| skill_studio_host::agent_report_reads::skill_lists_answer(rt, ctx, &req),
            )
        })
        .await
    }

    #[tool(
        title = "Agent extras",
        description = "What each agent loads besides skills: hook events, MCP server names and instruction files (CLAUDE.md, AGENTS.md), per agent and place. Names only: no config values or file contents. Writes nothing; a declaration may be turned off or untrusted in the agent.",
        annotations(read_only_hint = true, open_world_hint = false),
        output_schema = output_schema::<ExtrasAnswer>()
    )]
    async fn extras(
        &self,
        Parameters(req): Parameters<ExtrasListRequest>,
        context: RequestContext<RoleServer>,
    ) -> CallToolResult {
        with_tool_progress(&context, || {
            run_agent_read(
                "extras",
                Operation::Extras,
                false,
                &req.view(),
                req.detail,
                &req.cursor_seed(),
                Arc::new(NeverCancel),
                |rt, ctx| skill_studio_host::agent_report_reads::extras_answer(rt, ctx, &req),
            )
        })
        .await
    }

    #[tool(
        title = "Skill usage",
        description = "Count each installed skill once per local session (default 30 days). Group or filter by skill, agent or project, most used first. Full detail adds gaps and triggers to regular counts. sessions: true adds sessions started in the window (OpenCode: last updated), including earlier loads and possible misses. compare: true gives advice from uses and listings. actions: true instead shows skills loaded before local PRs and pushes, counted separately by call time.",
        annotations(read_only_hint = true, open_world_hint = false),
        output_schema = usage_output_schema()
    )]
    async fn usage(
        &self,
        Parameters(req): Parameters<UsageRequest>,
        context: RequestContext<RoleServer>,
    ) -> CallToolResult {
        with_tool_progress(&context, || {
            if req.actions {
                return run_agent_read(
                    "usage",
                    Operation::SkillSessions,
                    false,
                    &req.view(),
                    req.detail,
                    &req.cursor_seed(),
                    Arc::new(NeverCancel),
                    |rt, ctx| skill_studio_host::agent_report_reads::usage_actions(rt, ctx, &req),
                );
            }
            let cache = scope::desktop_usage_cache();
            run_agent_read(
                "usage",
                Operation::SkillUsage,
                false,
                &req.view(),
                req.detail,
                &req.cursor_seed(),
                Arc::new(NeverCancel),
                |rt, ctx| {
                    skill_studio_host::agent_report_reads::usage_answer(
                        rt,
                        ctx,
                        &req,
                        cache.as_deref(),
                    )
                },
            )
        })
        .await
    }

    #[tool(
        title = "Change history",
        description = "Changes, newest first, and interrupted writes that block changes. Missing status means done. Pass the undo handle to undo. Use check_drift to check files first. Page older changes with page.next as cursor.",
        annotations(read_only_hint = true, open_world_hint = false),
        output_schema = compact_output_schema::<HistoryAnswer>()
    )]
    async fn history(
        &self,
        Parameters(req): Parameters<HistoryRequest>,
        context: RequestContext<RoleServer>,
    ) -> CallToolResult {
        with_tool_progress(&context, || {
            run_agent_read(
                "history",
                // Opens the history; a fixture scope allows that read, as it
                // does for `list_events`.
                Operation::ListEvents,
                true,
                &ViewRequest::default(),
                req.detail,
                &req,
                Arc::new(NeverCancel),
                |rt, ctx| skill_studio_host::agent_report_reads::history_answer(rt, ctx, &req),
            )
        })
        .await
    }

    #[tool(
        title = "Installed packs",
        description = "Installed packs, pins, places, skills, edits and forks. Full detail adds copies, readers and install commands. Local only. Use check_updates with pack for upstream.",
        annotations(read_only_hint = true, open_world_hint = false),
        output_schema = compact_output_schema::<PacksAnswer>()
    )]
    async fn packs(
        &self,
        Parameters(req): Parameters<PacksRequest>,
        context: RequestContext<RoleServer>,
    ) -> CallToolResult {
        with_tool_progress(&context, || {
            run_agent_call(
                "packs",
                Operation::PackList,
                Access::Read {
                    with_history: false,
                    project: req.project_path.as_deref(),
                },
                &req.view(),
                req.detail,
                &req.cursor_seed(),
                Arc::new(NeverCancel),
                |rt, ctx| skill_studio_host::agent_report_reads::packs_answer(rt, ctx, &req),
            )
        })
        .await
    }

    #[tool(
        title = "Check for updates",
        description = "Updates and missing installs. Skill filters give each skill's status without pack checks. With pack, compare only packs, including new skills, subagents and fork differences. GitHub skills use gh, packs use git. Full detail adds versions or copies.",
        annotations(read_only_hint = true, open_world_hint = true),
        input_schema = check_updates_input_schema(),
        output_schema = compact_output_schema::<CheckUpdatesAnswer>()
    )]
    async fn check_updates(
        &self,
        Parameters(req): Parameters<CheckUpdatesRequest>,
        context: RequestContext<RoleServer>,
    ) -> CallToolResult {
        let cancel = call_cancel(&context);
        with_tool_progress(&context, || {
            run_agent_call(
                "check_updates",
                match req.pack.as_deref() {
                    None => Operation::Outdated,
                    Some("*") => Operation::PackList,
                    Some(_) => Operation::PackShow,
                },
                Access::Read {
                    with_history: req.pack.is_none(),
                    project: req.project_path.as_deref(),
                },
                &req.view(),
                req.detail,
                &req.cursor_seed(),
                cancel,
                |rt, ctx| {
                    let packs = crate::pack_remote(rt, true);
                    skill_studio_host::agent_report_reads::check_updates_answer(
                        rt,
                        ctx,
                        &req,
                        packs.as_ref().map(|remote| remote as _),
                    )
                },
            )
        })
        .await
    }

    #[tool(
        title = "Remove skills",
        description = "Remove shared copies. The installer may also delete agent folders and links. Preview with dry_run: true. One undo handle restores all changes.",
        annotations(read_only_hint = false, destructive_hint = true, open_world_hint = true),
        input_schema = input_schema::<RemoveSkillsRequest>(),
        output_schema = batch_schema(&["where", "warnings"])
    )]
    async fn remove(
        &self,
        Parameters(req): Parameters<RemoveSkillsRequest>,
        context: RequestContext<RoleServer>,
    ) -> CallToolResult {
        with_tool_progress(&context, || {
            run_write_tool(
                "remove",
                Operation::Remove,
                &req,
                None,
                skill_studio_core::agent::writes::remove,
            )
        })
        .await
    }

    #[tool(
        title = "Remove a pack",
        description = "Remove up to 100 skills from one pack across home and tracked repos unless project_path limits it. Skips local edits, forks, plugins and npm packages. Preview affected folders and links with dry_run. One undo handle restores all changes.",
        annotations(read_only_hint = false, destructive_hint = true, open_world_hint = true),
        input_schema = input_schema::<RemovePackRequest>(),
        output_schema = batch_schema(&["where", "warnings", "skipped", "skipped_total"])
    )]
    async fn remove_pack(
        &self,
        Parameters(req): Parameters<RemovePackRequest>,
        context: RequestContext<RoleServer>,
    ) -> CallToolResult {
        with_tool_progress(&context, || {
            run_write_tool(
                "remove_pack",
                Operation::PackRemove,
                &req,
                req.project_path.as_deref(),
                skill_studio_core::agent::writes::remove_pack,
            )
        })
        .await
    }

    #[tool(
        title = "Park skills",
        description = "Park skills for every agent: moves each copy into Skill Studio's parked folder, so no agent loads it. Takes up to 100 skill names, or copy refs from skill when a skill has copies in several places. Checks every one before moving any. Answer: what changed, from where to where, and one undo handle for the whole call; undo reverses it. For a large or unfamiliar change, try dry_run: true first; it changes nothing.",
        annotations(read_only_hint = false, destructive_hint = true, open_world_hint = true),
        input_schema = input_schema::<SkillsWriteRequest>(),
        output_schema = write_schema(&["from", "to", "warnings"])
    )]
    async fn park(
        &self,
        Parameters(req): Parameters<SkillsWriteRequest>,
        context: RequestContext<RoleServer>,
    ) -> CallToolResult {
        with_tool_progress(&context, || {
            run_write_tool(
                "park",
                Operation::Park,
                &req,
                None,
                skill_studio_core::agent::writes::park,
            )
        })
        .await
    }

    #[tool(
        title = "Turn skills off for one agent",
        description = "Hide skills from one agent. One repo: copy ref for a repo skill, project_path for a global skill. Global changes may split or park. Only Codex hides a plugin skill. Ask before confirm_shared. One Undo.",
        annotations(read_only_hint = false, destructive_hint = true, open_world_hint = true),
        input_schema = input_schema::<AgentWriteRequest>(),
        output_schema = write_schema(&["from", "to", "kept_by", "open_sessions", "warnings"])
    )]
    async fn turn_off(
        &self,
        Parameters(req): Parameters<AgentWriteRequest>,
        context: RequestContext<RoleServer>,
    ) -> CallToolResult {
        with_tool_progress(&context, || {
            run_write_tool(
                "turn_off",
                Operation::TurnOffForAgent,
                &req,
                req.project_path.as_deref(),
                skill_studio_core::agent::agent_writes::turn_off,
            )
        })
        .await
    }

    #[tool(
        title = "Turn skills back on for one agent",
        description = "Reverse turn_off in the same scope. Use project_path for a global skill in one repo. Ask before confirm_shared. Use unpark for skills parked everywhere. One Undo.",
        annotations(read_only_hint = false, destructive_hint = true, open_world_hint = true),
        input_schema = input_schema::<AgentWriteRequest>(),
        output_schema = write_schema(&["from", "to", "open_sessions"])
    )]
    async fn turn_on(
        &self,
        Parameters(req): Parameters<AgentWriteRequest>,
        context: RequestContext<RoleServer>,
    ) -> CallToolResult {
        with_tool_progress(&context, || {
            run_write_tool(
                "turn_on",
                Operation::TurnOnForAgent,
                &req,
                req.project_path.as_deref(),
                skill_studio_core::agent::agent_writes::turn_on,
            )
        })
        .await
    }

    #[tool(
        title = "Set skill mode",
        description = "Set skills to manual (they start only when named) or auto (the model may also start them). Every copy, or with agent only the copy that agent reads; refuses when other agents read that copy too. Takes up to 100 skill names or copy refs. Answer: what changed and one undo handle for the whole call. For a large or unfamiliar change, try dry_run: true first; it changes nothing.",
        annotations(read_only_hint = false, destructive_hint = true, open_world_hint = false),
        input_schema = input_schema::<SetModeRequest>(),
        output_schema = write_schema(&["where", "mode"])
    )]
    async fn set_mode(
        &self,
        Parameters(req): Parameters<SetModeRequest>,
        context: RequestContext<RoleServer>,
    ) -> CallToolResult {
        with_tool_progress(&context, || {
            run_write_tool(
                "set_mode",
                Operation::Invocation,
                &req,
                None,
                skill_studio_core::agent::agent_writes::set_mode,
            )
        })
        .await
    }

    #[tool(
        title = "Fix skills",
        description = "Fix skills: repairs what Skill Studio can repair (a SKILL.md header it can rewrite safely) and names every problem it cannot fix, and why. Takes up to 100 skill names or copy refs, or all: true for every Broken and Warning skill. Answer: what changed, what is left and why, and one undo handle for the whole call. For a large or unfamiliar change, try dry_run: true first; it changes nothing.",
        annotations(read_only_hint = false, destructive_hint = true, open_world_hint = false),
        input_schema = input_schema::<FixRequest>(),
        output_schema = write_schema(&["where", "fixed", "left"])
    )]
    async fn fix(
        &self,
        Parameters(req): Parameters<FixRequest>,
        context: RequestContext<RoleServer>,
    ) -> CallToolResult {
        with_tool_progress(&context, || {
            run_write_tool(
                "fix",
                Operation::FixSkill,
                &req,
                None,
                skill_studio_core::agent::skill_writes::fix,
            )
        })
        .await
    }

    #[tool(
        title = "Split shared skills",
        description = "Split skills: replaces each skill's shared folder copy with a real copy for every agent that reads it, so each agent's copy can change on its own. No agent loses the skill; to turn it off for one agent, use turn_off. After a split, npx skills update updates none of these copies. Takes up to 100 skill names or shared copy refs. Answer: the copy each agent got and one undo handle for the whole call. For a large or unfamiliar change, try dry_run: true first; it changes nothing.",
        annotations(read_only_hint = false, destructive_hint = true, open_world_hint = false),
        input_schema = input_schema::<SplitSkillsRequest>(),
        output_schema = write_schema(&["from", "to", "warnings"])
    )]
    async fn split(
        &self,
        Parameters(req): Parameters<SplitSkillsRequest>,
        context: RequestContext<RoleServer>,
    ) -> CallToolResult {
        with_tool_progress(&context, || {
            run_write_tool(
                "split",
                Operation::Split,
                &req,
                None,
                skill_studio_core::agent::skill_writes::split,
            )
        })
        .await
    }

    #[tool(
        title = "Export a pack",
        description = "Copy installed skills and a README to a new or empty folder. Preview files with dry_run. Never overwrites or publishes. No Undo handle. To reverse, remove only the exported files.",
        annotations(read_only_hint = false, destructive_hint = false, idempotent_hint = true, open_world_hint = false),
        input_schema = input_schema::<ExportPackRequest>(),
        output_schema = Arc::new(write_output_schema::<ExportPackAnswer>())
    )]
    async fn export_pack(
        &self,
        Parameters(req): Parameters<ExportPackRequest>,
        context: RequestContext<RoleServer>,
    ) -> CallToolResult {
        with_tool_progress(&context, || {
            run_agent_call(
                "export_pack",
                Operation::PackExport,
                Access::Write(req.pack.project_path.as_deref()),
                &ViewRequest::default(),
                req.detail,
                &(),
                call_cancel(&context),
                |rt, ctx| {
                    if !req.pack.dry_run {
                        return export_pack(rt, ctx, &req);
                    }
                    // The exporter already plans without writing. Its scan
                    // also needs a lease that creates no lock files.
                    let mut preview = rt.clone();
                    preview.ports.leases = Arc::new(DryRunLeases::new(scope::resolve().1));
                    export_pack(&preview, ctx, &req)
                },
            )
        })
        .await
    }

    #[tool(
        title = "Install skills",
        description = "Give skill and source (default skills_sh), method copy with skill and files, or pack with optional skills. Up to 100 new skills. Packs always add a shared copy. Use dry_run to check paths and readers first. One undo handle. Repeat project_path for Undo and Redo.",
        annotations(read_only_hint = false, destructive_hint = true, open_world_hint = true),
        input_schema = install_input_schema(),
        output_schema = batch_schema(&["where", "warnings", "unchanged"])
    )]
    async fn install(
        &self,
        Parameters(req): Parameters<InstallSkillsRequest>,
        context: RequestContext<RoleServer>,
    ) -> CallToolResult {
        with_tool_progress(&context, || {
            let operation = if req.pack.is_some() {
                Operation::PackAdd
            } else {
                Operation::Install
            };
            run_agent_write(
                "install",
                operation,
                req.detail,
                req.project_path.as_deref(),
                |rt, ctx| {
                    let remote =
                        super::pack_remote(rt, req.pack.is_some() && req.skills.is_empty());
                    let mut rt = rt.clone();
                    if req.dry_run {
                        let leases = Arc::new(DryRunLeases::new(scope::resolve().1));
                        if req.pack.is_some() {
                            // The pack planner only reads the inventory and source.
                            rt.ports.leases = leases;
                        } else {
                            let umask = skill_studio_host::process_umask()
                                .map_err(|error| CoreError::io(std::env::temp_dir(), error))?;
                            rt = skill_studio_core::dry_run::DryRun::runtime(&rt, leases, umask).0;
                        }
                    }
                    skill_studio_core::agent::install_skills::install(
                        &rt,
                        ctx,
                        &req,
                        remote.as_ref().map(|r| r as _),
                    )
                },
            )
        })
        .await
    }

    #[tool(
        title = "Update skills",
        description = "Update skills to their source's latest, with the tool that installed them: skills by name, the skills of one pack (its source, as packs shows it), or all with a newer version. Skips skills with local edits unless overwrite_edits, and plugin skills, whose own update command it names. Answer: what changed, how many were up to date, what it skipped and why, and one undo handle for the whole call. For a large or unfamiliar change, try dry_run: true first; it changes nothing.",
        annotations(read_only_hint = false, destructive_hint = true, open_world_hint = true),
        input_schema = input_schema::<UpdateSkillsRequest>(),
        output_schema = write_schema(&["where", "warnings", "skipped", "skipped_total", "up_to_date"])
    )]
    async fn update(
        &self,
        Parameters(req): Parameters<UpdateSkillsRequest>,
        context: RequestContext<RoleServer>,
    ) -> CallToolResult {
        with_tool_progress(&context, || {
            run_agent_write(
                "update",
                Operation::PackUpdate,
                req.detail,
                None,
                |rt, ctx| {
                    let mut rt = rt.clone();
                    if req.dry_run {
                        // It asks the sources, so it runs on the real disk; these
                        // leases create no lock file there.
                        rt.ports.leases = Arc::new(DryRunLeases::new(scope::resolve().1));
                    }
                    skill_studio_core::agent::update_skills::update(&rt, ctx, &req)
                },
            )
        })
        .await
    }

    #[tool(
        title = "Set review date",
        description = "Set a review date (YYYY-MM-DD) or clear it with date: none for up to 100 skill names or copy refs. List overdue skills with skills {status: review_due}. Preview with dry_run: true. Returns changes and one undo handle for the whole call.",
        annotations(read_only_hint = false, destructive_hint = true, open_world_hint = false),
        input_schema = input_schema::<SetReviewRequest>(),
        output_schema = write_schema(&["review"])
    )]
    async fn set_review(
        &self,
        Parameters(req): Parameters<SetReviewRequest>,
        context: RequestContext<RoleServer>,
    ) -> CallToolResult {
        with_tool_progress(&context, || {
            run_write_tool(
                "set_review",
                Operation::Review,
                &req,
                None,
                skill_studio_core::agent::skill_writes::set_review,
            )
        })
        .await
    }

    #[tool(
        title = "Unpark skills",
        description = "Unpark skills: brings parked skills back for every agent, where each was parked from. Takes up to 100 skill names, or parked copy refs from skill. Checks every one before moving any. Answer: what changed and one undo handle for the whole call; undo parks them again. For a large or unfamiliar change, try dry_run: true first; it changes nothing.",
        annotations(read_only_hint = false, destructive_hint = true, open_world_hint = true),
        input_schema = input_schema::<SkillsWriteRequest>(),
        output_schema = write_schema(&["from", "to", "warnings"])
    )]
    async fn unpark(
        &self,
        Parameters(req): Parameters<SkillsWriteRequest>,
        context: RequestContext<RoleServer>,
    ) -> CallToolResult {
        with_tool_progress(&context, || {
            run_write_tool(
                "unpark",
                Operation::Unpark,
                &req,
                None,
                skill_studio_core::agent::writes::unpark,
            )
        })
        .await
    }

    #[tool(
        title = "Undo a change",
        description = "Pass the undo handle from a write or history. Repeat project_path for repo changes. Reverses the batch newest first. Refuses before writing if any change cannot be undone. Returns open_sessions and an undo handle for redo when possible. Preview with dry_run: true.",
        annotations(read_only_hint = false, destructive_hint = true, open_world_hint = true),
        input_schema = input_schema::<UndoRequest>(),
        output_schema = write_schema(&["from", "to", "where", "undid", "open_sessions"])
    )]
    async fn undo(
        &self,
        Parameters(req): Parameters<UndoRequest>,
        context: RequestContext<RoleServer>,
    ) -> CallToolResult {
        with_tool_progress(&context, || {
            run_write_tool(
                "undo",
                Operation::RestoreEvent,
                &req,
                req.project_path.as_deref(),
                skill_studio_core::agent::writes::undo,
            )
        })
        .await
    }
}
