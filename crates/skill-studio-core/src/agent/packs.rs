//! The `packs` read: installed packs (one source that ships skills) and
//! their skills, from local files only. `check_updates` asks the sources.

use std::path::PathBuf;

use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

use crate::agent::agent_answer::{AnswerDetail, AnswerPayload};
use crate::agent::where_label::ProjectNames;
use crate::pack::{matches_source, PackKind, PackReport};
use crate::scope::NormalizedScope;
use crate::view::{ViewList, ViewRequest};

/// Input of `packs`.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(default, deny_unknown_fields)]
pub struct PacksRequest {
    /// Only the pack with this source, as `packs` lists it.
    pub source: Option<String>,
    /// Only this project, even if it is not tracked yet.
    pub project_path: Option<PathBuf>,
    /// Packs to return; `0` returns only the count.
    pub limit: Option<usize>,
    /// Continue the packs with the `next` of their `page`.
    pub cursor: Option<String>,
    /// Pack fields to keep; empty keeps every field.
    pub fields: Vec<String>,
    /// `full` adds copies, readers and commands, up to 32 KB.
    pub detail: AnswerDetail,
}

impl PacksRequest {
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
        PacksRequest {
            limit: None,
            cursor: None,
            fields: Vec::new(),
            ..self.clone()
        }
    }
}

/// The `packs` answer.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct PacksAnswer {
    /// Packs that match.
    pub count: usize,
    /// The packs, by kind and source.
    pub packs: Vec<PackRow>,
    /// Some of the disk could not be read.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub partial: bool,
    /// What could not be read.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    #[schemars(extend("x-untrusted" = true))]
    pub notes: Vec<String>,
}

impl AnswerPayload for PacksAnswer {
    const LISTS: &'static [ViewList<'static>] =
        &[ViewList::new("/packs", &["/source", "/kind", "/pin"])
            .with_nested("/copies", &["/name", "/where"])];

    fn mark_partial(&mut self, note: String) {
        self.partial = true;
        self.notes.push(note);
    }
}

/// One pack.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct PackRow {
    /// `owner/repo`, git URL, npm package, or `plugin@marketplace`.
    #[schemars(extend("x-untrusted" = true))]
    pub source: String,
    /// The tool that installed it.
    pub kind: PackKind,
    /// Branch, tag, commit or version it is pinned to.
    #[serde(skip_serializing_if = "Option::is_none")]
    #[schemars(extend("x-untrusted" = true))]
    pub pin: Option<String>,
    /// Places with a skill of this pack.
    #[schemars(extend("x-untrusted" = true))]
    pub r#where: Vec<String>,
    /// Skills recorded for this pack, including missing folders.
    #[schemars(extend("x-untrusted" = true))]
    pub skills: Vec<String>,
    /// Skills with a recorded installation but no folder at that place.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    #[schemars(extend("x-untrusted" = true))]
    pub missing: Vec<String>,
    /// Skills changed on this computer since the pack installed them.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    #[schemars(extend("x-untrusted" = true))]
    pub edited: Vec<String>,
    /// Skills kept as forks that follow the pack.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    #[schemars(extend("x-untrusted" = true))]
    pub forked: Vec<String>,
    /// `detail: "full"`: a command a teammate can run to install it.
    #[serde(skip_serializing_if = "Option::is_none")]
    #[schemars(extend("x-untrusted" = true))]
    pub install: Option<String>,
    /// Commands the owner of a pack provides for updates.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    #[schemars(extend("x-untrusted" = true))]
    pub update_commands: Vec<String>,
    /// Source before a move to a fork.
    #[serde(skip_serializing_if = "Option::is_none")]
    #[schemars(extend("x-untrusted" = true))]
    pub original: Option<String>,
    /// Full detail, including lock entries with no folder.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    #[schemars(extend("x-untrusted" = true))]
    pub copies: Vec<PackCopy>,
}

/// One installation or lock entry.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct PackCopy {
    name: String,
    r#where: String,
    /// Absent for a missing folder.
    #[serde(skip_serializing_if = "Option::is_none")]
    path: Option<String>,
    agents: Vec<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    edited: Option<bool>,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    forked: bool,
}

/// Builds the `packs` answer from the local pack report.
pub fn build_packs(
    report: &PackReport,
    request: &PacksRequest,
    names: &ProjectNames,
    scope: &NormalizedScope,
) -> PacksAnswer {
    let full = request.detail == AnswerDetail::Full;
    let packs: Vec<PackRow> = report
        .packs
        .iter()
        .filter(|pack| {
            request
                .source
                .as_ref()
                .is_none_or(|s| matches_source(pack.kind, &pack.source, pack.ref_pin.as_deref(), s))
        })
        .map(|pack| {
            let selected = |include: fn(&crate::pack::PackSkill) -> bool| {
                let mut skills: Vec<_> = pack
                    .skills
                    .iter()
                    .filter(|s| include(s))
                    .map(|s| s.name.clone())
                    .collect();
                skills.sort_unstable();
                skills.dedup();
                skills
            };
            PackRow {
                source: pack.source.clone(),
                kind: pack.kind,
                pin: pack.ref_pin.clone(),
                r#where: pack.scopes.iter().map(|s| names.scope_label(s)).collect(),
                skills: selected(|_| true),
                missing: selected(|s| s.path.is_none()),
                edited: selected(|s| s.edited == Some(true)),
                forked: selected(|s| s.forked),
                install: pack.install_command.clone(),
                original: pack.original.as_ref().map(|o| o.source.clone()),
                update_commands: if full {
                    pack.update_commands.clone()
                } else {
                    vec![]
                },
                copies: if full {
                    pack.skills
                        .iter()
                        .map(|skill| PackCopy {
                            name: skill.name.clone(),
                            r#where: names.scope_label(&skill.scope),
                            path: skill.path.as_deref().map(|path| scope.display_path(path)),
                            agents: skill.agents.clone(),
                            edited: skill.edited,
                            forked: skill.forked,
                        })
                        .collect()
                } else {
                    vec![]
                },
            }
        })
        .collect();
    PacksAnswer {
        count: packs.len(),
        packs,
        partial: false,
        notes: Vec::new(),
    }
}
