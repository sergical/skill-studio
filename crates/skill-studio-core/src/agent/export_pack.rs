//! An export creates a standalone pack. It has no history row or Undo handle.

use std::path::PathBuf;

use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

use crate::agent::{AnswerDetail, AnswerPayload};
use crate::pack_export::{PackExportRequest, PackExportSkill};
use crate::ports::{OpContext, Runtime};
use crate::{ops, CoreError};

/// Input of `export_pack`.
#[derive(Debug, Deserialize, JsonSchema)]
pub struct ExportPackRequest {
    /// Same destination, selection and preview as the CLI and desktop.
    #[serde(flatten)]
    pub pack: PackExportRequest,
    /// Full detail includes the file list even after writing.
    #[serde(default)]
    pub detail: AnswerDetail,
}

/// The exported pack, or the same plan before writing.
#[derive(Serialize, JsonSchema)]
pub struct ExportPackAnswer {
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    dry_run: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    #[schemars(extend("x-untrusted" = true))]
    dir: Option<String>,
    changed: Vec<PackExportSkill>,
    changed_total: usize,
    /// Relative paths under dir, on preview or with full detail.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    #[schemars(extend("x-untrusted" = true))]
    files: Vec<PathBuf>,
    files_total: usize,
    /// The README's install line for use after publishing.
    #[serde(skip_serializing_if = "Option::is_none")]
    #[schemars(extend("x-untrusted" = true))]
    install_command: Option<String>,
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    partial: bool,
    notes: Vec<String>,
}

impl AnswerPayload for ExportPackAnswer {
    fn mark_partial(&mut self, note: String) {
        self.partial = true;
        self.notes.push(note);
    }
}

impl ops::Outcome for ExportPackAnswer {}

/// Use the exporter's file plan for both calls. It reads through held
/// folders and only creates files after it has collected the whole pack.
pub fn export_pack(
    rt: &Runtime,
    ctx: &OpContext,
    req: &ExportPackRequest,
) -> Result<ExportPackAnswer, CoreError> {
    let report = ops::pack_export(rt, ctx, &req.pack)?;
    let full = req.detail == AnswerDetail::Full;
    let show_files = report.dry_run || full;
    let show_command = full || (!report.dry_run && req.pack.source.is_some());
    let mut answer = ExportPackAnswer {
        dry_run: report.dry_run,
        dir: None,
        changed: Vec::new(),
        changed_total: report.skills.len(),
        files: Vec::new(),
        files_total: report.files.len(),
        install_command: None,
        partial: false,
        notes: vec!["No Undo. To reverse an export, remove only the exported files after checking for later edits.".into()],
    };

    // Reserve the keys, counts, notes and untrusted paths. An export can
    // have 10,000 files, so charge each row once. Never cut a path or command.
    let mut left = req.detail.budget_bytes() - 512;
    let dir = rt.scope.display_path(&report.dir);
    if fits(&dir, &mut left) {
        answer.dir = Some(dir);
    }
    if show_command && fits(&report.install_command, &mut left) {
        answer.install_command = Some(report.install_command);
    }
    for mut skill in report.skills {
        skill.from = rt.scope.display_path(&skill.from).into();
        if !fits(&skill, &mut left) {
            break;
        }
        answer.changed.push(skill);
    }
    if show_files {
        answer.files = report
            .files
            .into_iter()
            .take_while(|file| fits(file, &mut left))
            .collect();
    }
    if answer.dir.is_none()
        || answer.changed.len() < answer.changed_total
        || (show_files && answer.files.len() < answer.files_total)
        || (show_command && answer.install_command.is_none())
    {
        answer.notes.push(if report.dry_run && full {
            "Some details did not fit. Totals cover the whole selection."
        } else if report.dry_run {
            "Some details did not fit. Preview fewer skills or use detail: \"full\"."
        } else {
            "Some details did not fit. See the exported folder and its README for the install line."
        }.into());
    }
    Ok(answer)
}

fn fits(value: &impl Serialize, left: &mut usize) -> bool {
    let Ok(bytes) = serde_json::to_vec(value) else {
        return false;
    };
    if bytes.len() >= *left {
        return false;
    }
    *left -= bytes.len() + 1;
    true
}
