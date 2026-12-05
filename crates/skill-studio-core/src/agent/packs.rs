//! The `packs` read: installed packs (one source that ships skills) and
//! their skills, from local files only. `check_updates` asks the sources.

use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

use crate::agent::agent_answer::{AnswerDetail, AnswerPayload};
use crate::agent::where_label::ProjectNames;
use crate::identity::RootScope;
use crate::pack::{PackKind, PackReport};
use crate::view::{ViewList, ViewRequest};

/// Input of `packs`.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(default, deny_unknown_fields)]
pub struct PacksRequest {
    /// Only the pack with this source, as `packs` lists it.
    pub source: Option<String>,
    /// Packs to return; `0` returns only the count.
    pub limit: Option<usize>,
    /// Continue the packs with the `next` of their `page`.
    pub cursor: Option<String>,
    /// Pack fields to keep; empty keeps every field.
    pub fields: Vec<String>,
    /// `full` adds the install and update commands and raises the size
    /// limit from 4 KB to 32 KB.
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
        &[ViewList::new("/packs", &["/source", "/kind", "/pin"])];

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
    /// Its installed skills, by name.
    #[schemars(extend("x-untrusted" = true))]
    pub skills: Vec<String>,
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
}

/// Builds the `packs` answer from the local pack report.
pub fn build_packs(
    report: &PackReport,
    request: &PacksRequest,
    names: &ProjectNames,
) -> PacksAnswer {
    let label = |scope: &RootScope| match scope {
        RootScope::Global => "global".to_owned(),
        RootScope::Project(project) => format!("project:{}", names.project_label(&project.0)),
    };
    let packs: Vec<PackRow> = report
        .packs
        .iter()
        .filter(|pack| request.source.as_ref().is_none_or(|s| *s == pack.source))
        .map(|pack| {
            let mut skills: Vec<String> = pack.skills.iter().map(|s| s.name.clone()).collect();
            skills.sort_unstable();
            skills.dedup();
            let mut edited: Vec<String> = pack
                .skills
                .iter()
                .filter(|s| s.edited == Some(true))
                .map(|s| s.name.clone())
                .collect();
            edited.dedup();
            let mut forked: Vec<String> = pack
                .skills
                .iter()
                .filter(|s| s.forked)
                .map(|s| s.name.clone())
                .collect();
            forked.dedup();
            PackRow {
                source: pack.source.clone(),
                kind: pack.kind,
                pin: pack.ref_pin.clone(),
                r#where: pack.scopes.iter().map(label).collect(),
                skills,
                edited,
                forked,
                install: (request.detail == AnswerDetail::Full)
                    .then(|| pack.install_command.clone())
                    .flatten(),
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

#[cfg(test)]
mod tests {
    use super::*;
    use crate::agent::agent_answer::{agent_answer, AnswerMeta, AnswerScope, SHORTENED_ROW_NOTE};
    use crate::scope::{ScopeId, ScopeKind};

    /// Flow: `packs` on a home with one pack of 400 skills, whose row alone
    /// is over the 4 KB default.
    /// Expectation: the row still names its source, kind and pin, and a
    /// note says `detail: "full"` shows the rest.
    #[test]
    fn a_pack_too_big_for_the_answer_keeps_its_source() {
        let pack = PackRow {
            source: "owner/big-pack".into(),
            kind: PackKind::SkillsSh,
            pin: Some("main".into()),
            r#where: vec!["global".into()],
            skills: (0..400).map(|i| format!("big-pack-skill-{i:03}")).collect(),
            edited: Vec::new(),
            forked: Vec::new(),
            install: None,
        };
        let answer = PacksAnswer {
            count: 1,
            packs: vec![pack],
            partial: false,
            notes: Vec::new(),
        };
        let meta = AnswerMeta {
            correlation_id: "c".into(),
            scope: AnswerScope {
                id: ScopeId::for_canonical_home(std::path::Path::new("/h")),
                kind: ScopeKind::Live,
                home: "/h".into(),
            },
        };
        let request = PacksRequest::default();
        let shown = agent_answer(
            Ok(answer),
            &request.view(),
            request.detail,
            &request.cursor_seed(),
            &meta,
        )
        .structured;
        assert_eq!(
            shown["packs"][0],
            serde_json::json!({"source": "owner/big-pack", "kind": "skills_sh", "pin": "main"}),
            "{shown}"
        );
        assert_eq!(shown["notes"], serde_json::json!([SHORTENED_ROW_NOTE]));
    }
}
