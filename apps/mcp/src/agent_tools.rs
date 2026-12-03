//! The schema 2 read tools: `overview`, `skills` and `skill`
//! (docs/spec-agent-surface.md). They answer with the lean schema 2 answer
//! that `skill_studio_core::agent` builds: `untrusted` first, the result's
//! fields, `page` only when a list was cut, errors as
//! `{error: {code, message, fix?}}`, and scope and correlation id in
//! `_meta`. This adapter only wires: the host gathers, the core builds.

use std::sync::Arc;

use rmcp::handler::server::wrapper::Parameters;
use rmcp::model::{CallToolResult, MetaObject};
use rmcp::service::RequestContext;
use rmcp::{tool, tool_router, RoleServer};
use skill_studio_core::agent::agent_answer::{
    agent_answer, agent_error_payload, agent_output_schema, fold_error_path, AnswerMeta,
    AnswerScope,
};
use skill_studio_core::agent::overview::{OverviewAnswer, OverviewRequest};
use skill_studio_core::agent::skill_detail::{SkillAnswer, SkillRequest};
use skill_studio_core::agent::skills_list::{SkillsAnswer, SkillsRequest};
use skill_studio_core::agent::{AnswerDetail, AnswerPayload};
use skill_studio_core::identity::CorrelationId;
use skill_studio_core::ops::Operation;
use skill_studio_core::ports::{OpContext, Runtime};
use skill_studio_core::view::ViewRequest;
use skill_studio_core::CoreError;

use crate::{build_runtime, scope, with_tool_progress, SkillStudioServer};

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

/// Runs one schema 2 read: builds a fresh `Runtime`, calls `read`, and
/// turns its result or error into the answer, with the same compact JSON
/// as the text block for clients that show only text.
fn run_agent_read<T: AnswerPayload>(
    tool: &'static str,
    operation: Operation,
    with_history: bool,
    view: &ViewRequest,
    detail: AnswerDetail,
    query_seed: &impl serde::Serialize,
    read: impl FnOnce(&Runtime, &OpContext) -> Result<T, CoreError>,
) -> CallToolResult {
    let correlation_id = CorrelationId(ulid::Ulid::generate().to_string());
    let (runtime_scope, lease_root) = scope::resolve();
    let answer = match build_runtime(operation, with_history, &runtime_scope, lease_root) {
        Ok(rt) => {
            let meta = AnswerMeta {
                correlation_id: correlation_id.0.clone(),
                scope: AnswerScope::of(&rt.scope.effective()),
            };
            let ctx = OpContext::uncancellable(correlation_id);
            let result = read(&rt, &ctx).map_err(|error| fold_error_path(error, &rt.scope));
            agent_answer(result, view, detail, &(tool, query_seed), &meta)
        }
        Err(error) => {
            skill_studio_host::telemetry::record_early_refusal(
                skill_studio_host::telemetry::Surface::Mcp,
                operation,
                &correlation_id,
                error.code,
            );
            let error = fold_error_path(error, &runtime_scope);
            let meta = AnswerMeta {
                correlation_id: correlation_id.0,
                scope: AnswerScope {
                    id: skill_studio_core::ScopeId::for_canonical_home(&runtime_scope.home_root),
                    kind: runtime_scope.kind,
                    home: runtime_scope.home_root,
                },
            };
            skill_studio_core::agent::AgentAnswer {
                structured: agent_error_payload(&error, detail, &meta.correlation_id),
                meta: meta.to_json(),
                is_error: true,
            }
        }
    };
    let meta = match answer.meta {
        serde_json::Value::Object(meta) => Some(MetaObject(meta)),
        _ => None,
    };
    let result = if answer.is_error {
        CallToolResult::structured_error(answer.structured)
    } else {
        CallToolResult::structured(answer.structured)
    };
    result.with_meta(meta)
}

#[tool_router(router = agent_tool_router, vis = "pub(crate)")]
impl SkillStudioServer {
    #[tool(
        title = "Skills overview",
        description = "Start here. Overview of the agent skills on this computer: counts (skills, used and unused in 30 days, parked, per agent), what needs attention (broken, warnings, updates), and up to 10 candidates per job (unused, duplicate, broken), each with uses, where its copies are, the skills that depend on it and anything that blocks the change. Show the suggested park call to the person before running it. Inspect duplicates and broken skills with skill.",
        annotations(read_only_hint = true, open_world_hint = false),
        output_schema = output_schema::<OverviewAnswer>(),
        meta = always_load_meta()
    )]
    async fn overview(
        &self,
        Parameters(req): Parameters<OverviewRequest>,
        context: RequestContext<RoleServer>,
    ) -> CallToolResult {
        let cache = scope::desktop_usage_cache();
        with_tool_progress(&context, || {
            run_agent_read(
                "overview",
                Operation::Library,
                false,
                &req.view(),
                req.detail,
                &req.detail,
                |rt, ctx| {
                    skill_studio_host::agent_reads::overview_answer(rt, ctx, cache.as_deref())
                },
            )
        })
        .await
    }

    #[tool(
        title = "List skills",
        description = "List and filter skills: by name or description (query), unused for N days, agent, source, status (broken, warning, update, duplicate, parked, turned_off, old_copy, changed_copy, mode_mismatch, review_due, missing) or mode (manual, auto). Sort by uses or name. Each row: name, uses, agents, source, status, copies. Pages with limit and cursor. Writes nothing.",
        annotations(read_only_hint = true, open_world_hint = false),
        output_schema = output_schema::<SkillsAnswer>()
    )]
    async fn skills(
        &self,
        Parameters(req): Parameters<SkillsRequest>,
        context: RequestContext<RoleServer>,
    ) -> CallToolResult {
        let cache = scope::desktop_usage_cache();
        with_tool_progress(&context, || {
            run_agent_read(
                "skills",
                Operation::Library,
                false,
                &req.view(),
                req.detail,
                &req.cursor_seed(),
                |rt, ctx| {
                    skill_studio_host::agent_reads::skills_answer(rt, ctx, &req, cache.as_deref())
                },
            )
        })
        .await
    }

    #[tool(
        title = "Skill details",
        description = "One skill in full, by name or by a copy's ref: description, source, uses by agent, each copy (ref, where, link or real copy, which agents read it and in which mode, status), problems with the fix call when Skill Studio can repair them, skills it mentions and skills that mention it, review date, and the last 3 changes with their undo handles. Writes nothing.",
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
}
