//! dotagents has no targeted install. Give it only the declarations supplying
//! this batch. Its generated settings and extra wildcard members stay there.
use std::path::{Path, PathBuf};

use crate::dotagents_ledger::{self as ledger, read_dotagents_ledger, read_toml};
use crate::dotagents_saved_entries::{Replacement, SavedEntries};
use crate::dto::UpdateRequest;
use crate::error::{CoreError, ErrorCode};
use crate::fsops::StageFile;
use crate::identity::RootScope;
use crate::ports::Runtime;

pub(super) struct DotagentsPlan {
    config: PathBuf,
    options: toml::Table,
    declaration: toml::Value,
    pub entries: SavedEntries,
}

fn invalid(path: &Path, why: impl Into<String>) -> CoreError {
    CoreError::new(ErrorCode::InvalidRequest, why).at(path)
}

impl DotagentsPlan {
    pub fn read(rt: &Runtime, req: &UpdateRequest) -> Result<Self, CoreError> {
        let fs = rt.ports.fs.as_ref();
        let project = match &req.scope {
            RootScope::Global => None,
            RootScope::Project(p) => Some(p.0.as_path()),
        };
        let dir = ledger::dotagents_dir(&rt.scope.home.lexical, project);
        let config = crate::ports::resolve_config_link(fs, &dir.join("agents.toml"))?;
        let name = &req.skill.0;
        let missing = || {
            invalid(
                &config,
                format!("No unique dotagents declaration and installed lock entry for {name}"),
            )
        };
        let installed = read_dotagents_ledger(fs, &dir)?
            .into_iter()
            .find(|r| r.name == *name)
            .ok_or_else(missing)?;
        let mut options = read_toml::<toml::Table>(fs, &config)?.ok_or_else(missing)?;
        let rows = options.remove("skills").ok_or_else(missing)?;
        for key in ["plugins", "subagents", "hooks", "mcp", "symlinks", "agents"] {
            options.remove(key);
        }
        let mut matches = rows.as_array().ok_or_else(missing)?.iter().filter(|row| {
            let row_name = row.get("name").and_then(toml::Value::as_str);
            if installed.has_manifest_row {
                return row_name == Some(name);
            }
            row_name == Some("*")
                && ledger::wildcard_selects(
                    row.get("source")
                        .and_then(toml::Value::as_str)
                        .unwrap_or_default(),
                    row.get("path").and_then(toml::Value::as_str),
                    row.get("exclude")
                        .and_then(toml::Value::as_array)
                        .is_some_and(|a| a.iter().any(|v| v.as_str() == Some(name))),
                    &installed.source,
                    Some(&installed.path),
                )
        });
        let mut declaration = matches.next().ok_or_else(missing)?.clone();
        if matches.next().is_some() {
            return Err(missing());
        }
        let source = declaration
            .get("source")
            .and_then(toml::Value::as_str)
            .ok_or_else(missing)?;
        crate::reported_sources::refuse_reported(Some(source), req.allow_reported_source)?;
        if ledger::is_local_path_source(source) {
            return Err(invalid(
                &config,
                format!("{name} is a local folder with no upstream to update"),
            ));
        }
        if let Some(pin) = &req.ref_pin {
            if !installed.update_moves_pin() || !crate::ops_fork::is_full_commit(pin) {
                return Err(invalid(
                    &config,
                    format!("The declaration for {name} no longer pins the installed commit"),
                ));
            }
            declaration["ref"] = pin.clone().into();
        }
        let entries = SavedEntries::for_update(rt, &dir, name, req.ref_pin.as_deref())?;
        Ok(Self {
            config,
            options,
            declaration,
            entries,
        })
    }

    pub fn seed<'a>(
        &self,
        plans: impl Iterator<Item = &'a Self>,
        cwd: &Path,
        files: &mut Vec<StageFile>,
    ) -> Result<(), CoreError> {
        let mut manifest = self.options.clone();
        let mut rows = Vec::new();
        for plan in plans {
            if plan.options != self.options || plan.config != self.config {
                return Err(invalid(
                    &self.config,
                    "The dotagents configuration changed while preparing the batch",
                ));
            }
            if !rows.contains(&plan.declaration) {
                rows.push(plan.declaration.clone());
            }
        }
        manifest.insert("skills".into(), toml::Value::Array(rows));
        let dir = if cwd.as_os_str().is_empty() {
            Path::new(".agents")
        } else {
            // Stop project discovery before it walks into a parent repository.
            files.push(StageFile {
                relative: cwd.join(".git/HEAD"),
                bytes: b"ref: refs/heads/main\n".to_vec(),
                mode: Some(0o600),
            });
            cwd
        };
        files.push(StageFile {
            relative: dir.join("agents.toml"),
            bytes: toml::to_string(&manifest)
                .map_err(|e| invalid(&self.config, e.to_string()))?
                .into_bytes(),
            mode: Some(0o600),
        });
        Ok(())
    }

    pub fn prepare(
        &mut self,
        rt: &Runtime,
        req: &UpdateRequest,
        cwd: &Path,
    ) -> Result<Vec<Replacement>, CoreError> {
        let current = Self::read(rt, req)?;
        if self.config != current.config
            || self.options != current.options
            || self.declaration != current.declaration
        {
            return Err(CoreError::new(
                ErrorCode::StaleProposal,
                format!(
                    "The declaration for {} changed during the update",
                    req.skill.0
                ),
            )
            .at(&self.config));
        }
        let dir = if req.scope == RootScope::Global {
            cwd.join(".agents")
        } else {
            cwd.to_owned()
        };
        let lock = dir.join("agents.lock");
        let output = read_dotagents_ledger(rt.ports.fs.as_ref(), &dir)?
            .into_iter()
            .find(|row| row.name == req.skill.0);
        let matches = output.is_some_and(|row| {
            self.declaration["source"].as_str() == Some(&row.source)
                && (row.has_manifest_row || row.supplied_by_wildcard)
                && req
                    .ref_pin
                    .as_ref()
                    .is_none_or(|pin| row.installed_commit.as_ref() == Some(pin))
                && (row.installed_commit.is_some() || row.resolved_url.is_some())
        });
        if !matches {
            return Err(invalid(
                &lock,
                format!(
                    "dotagents did not resolve {} from its declaration",
                    req.skill.0
                ),
            ));
        }
        self.entries.publish(rt, &lock)
    }
}
