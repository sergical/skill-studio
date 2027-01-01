//! The `extras` read: what each agent loads besides skills. Hook events,
//! MCP server names and instruction files, by agent and place, from
//! [`crate::extras::extras`]. Names only: no config values, no file
//! contents.

use std::collections::BTreeMap;
use std::path::Path;

use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

use crate::agent::agent_answer::{AnswerDetail, AnswerPayload};
use crate::agent::where_label::ProjectNames;
use crate::extras::ExtrasReport;
use crate::identity::AgentId;
use crate::view::{ViewList, ViewRequest};

/// Input of `extras`.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(default, deny_unknown_fields)]
pub struct ExtrasListRequest {
    /// Only this agent (`claude-code`, `codex`, ...).
    pub agent: Option<String>,
    /// Rows to return; `0` returns only the counts.
    pub limit: Option<usize>,
    /// Continue the rows with the `next` of their `page`.
    pub cursor: Option<String>,
    /// Row fields to keep; empty keeps every field.
    pub fields: Vec<String>,
    /// `full` adds each row's file and raises the size limit from 4 KB to
    /// 32 KB.
    pub detail: AnswerDetail,
}

impl ExtrasListRequest {
    /// The paging part of the input.
    pub fn view(&self) -> ViewRequest {
        ViewRequest {
            limit: self.limit,
            cursor: self.cursor.clone(),
            fields: self.fields.clone(),
            count_by: None,
        }
    }

    /// The question without its paging, which a cursor is bound to.
    #[must_use]
    pub fn cursor_seed(&self) -> Self {
        ExtrasListRequest {
            limit: None,
            cursor: None,
            fields: Vec::new(),
            ..self.clone()
        }
    }
}

/// What a row declares.
#[derive(
    Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize, JsonSchema,
)]
#[serde(rename_all = "snake_case")]
pub enum ExtraKind {
    /// A hook event with its handlers.
    Hook,
    /// An MCP server.
    McpServer,
    /// An instruction file such as `CLAUDE.md` or `AGENTS.md`.
    Instruction,
    /// A config file that could not be read.
    Unreadable,
}

/// The `extras` answer.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct ExtrasAnswer {
    /// Per agent: hook events, MCP servers, instruction files and
    /// unreadable config files.
    pub agents: BTreeMap<String, ExtraCounts>,
    /// One row per declaration, by agent, then place.
    pub extras: Vec<ExtraRow>,
    /// Some of the disk could not be read.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub partial: bool,
    /// What could not be read.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    #[schemars(extend("x-untrusted" = true))]
    pub notes: Vec<String>,
}

impl AnswerPayload for ExtrasAnswer {
    const LISTS: &'static [ViewList<'static>] = &[ViewList::new(
        "/extras",
        &["/agent", "/where", "/kind", "/name", "/file"],
    )];

    fn mark_partial(&mut self, note: String) {
        self.partial = true;
        self.notes.push(note);
    }
}

/// One agent's counts.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct ExtraCounts {
    /// Hook events.
    pub hooks: usize,
    /// MCP servers.
    pub mcp_servers: usize,
    /// Instruction files.
    pub instructions: usize,
    /// Config files that could not be read.
    #[serde(default, skip_serializing_if = "is_zero")]
    pub unreadable: usize,
}

#[allow(clippy::trivially_copy_pass_by_ref)]
fn is_zero(n: &usize) -> bool {
    *n == 0
}

/// One declaration.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct ExtraRow {
    /// Agent id.
    pub agent: String,
    /// `global` or `project:<name>`.
    #[schemars(extend("x-untrusted" = true))]
    pub r#where: String,
    /// What it is.
    pub kind: ExtraKind,
    /// Hook event, server name or instruction file name. Absent for an
    /// unreadable file.
    #[serde(skip_serializing_if = "Option::is_none")]
    #[schemars(extend("x-untrusted" = true))]
    pub name: Option<String>,
    /// Handlers of a hook event, when more than one.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub handlers: Option<usize>,
    /// The file that declares it; on an unreadable row and with
    /// `detail: "full"`.
    #[serde(skip_serializing_if = "Option::is_none")]
    #[schemars(extend("x-untrusted" = true))]
    pub file: Option<String>,
}

/// Builds the `extras` answer. `display` shows a path relative to the
/// home.
pub fn build_extras(
    report: &ExtrasReport,
    request: &ExtrasListRequest,
    names: &ProjectNames,
    display: impl Fn(&Path) -> String,
) -> ExtrasAnswer {
    let mut agents: BTreeMap<String, ExtraCounts> = BTreeMap::new();
    let mut extras = Vec::new();
    for entry in report.entries.iter().filter(|e| {
        request
            .agent
            .as_ref()
            .is_none_or(|a| AgentId::current(a) == e.harness)
    }) {
        let counts = agents.entry(entry.harness.clone()).or_default();
        let kind = if entry.status == "unreadable" {
            counts.unreadable += 1;
            ExtraKind::Unreadable
        } else {
            match entry.kind.as_str() {
                "hook" => {
                    counts.hooks += 1;
                    ExtraKind::Hook
                }
                "mcp_server" => {
                    counts.mcp_servers += 1;
                    ExtraKind::McpServer
                }
                "instruction" => {
                    counts.instructions += 1;
                    ExtraKind::Instruction
                }
                _ => {
                    counts.unreadable += 1;
                    ExtraKind::Unreadable
                }
            }
        };
        let place = entry.project.as_deref().map_or_else(
            || "global".to_owned(),
            |project| format!("project:{}", names.project_label(project)),
        );
        extras.push(ExtraRow {
            agent: entry.harness.clone(),
            r#where: place,
            kind,
            name: entry.name.clone(),
            handlers: (kind == ExtraKind::Hook && entry.count > 1).then_some(entry.count),
            file: (kind == ExtraKind::Unreadable || request.detail == AnswerDetail::Full)
                .then(|| display(&entry.path)),
        });
    }
    let mut answer = ExtrasAnswer {
        agents,
        extras,
        partial: false,
        notes: Vec::new(),
    };
    if answer.agents.values().any(|counts| counts.unreadable > 0) {
        answer.mark_partial("Some configuration files could not be read.".to_owned());
    }
    answer
}
