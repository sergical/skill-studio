//! `where` labels: the place of one copy of a skill, readable on its own.
//!
//! A place, then optionally `/` and an agent for that agent's own folder
//! there (docs/spec-agent-surface.md, "Refs and `where`"):
//!
//! - `global`: the shared `~/.agents/skills`;
//! - `global/codex`: Codex's own folder in the home;
//! - `project:app`, `project:app/codex`: the same inside a project, named
//!   by its folder name, or by its path when two projects share a folder
//!   name;
//! - `parked`, `parked/codex`: Skill Studio's parked folder, with the agent
//!   whose own folder the copy came from;
//! - `plugin/claude-code`: an agent's plugin cache.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

use crate::dto::{DeploymentDto, Inventory};
use crate::identity::{RootKind, RootRef, RootScope};

/// How each project is named in a `where` label: its folder name, or its
/// whole path when another project has the same folder name.
#[derive(Debug, Clone, Default)]
pub struct ProjectNames {
    shared_folder_names: BTreeMap<String, usize>,
}

impl ProjectNames {
    /// Names for every project the inventory covered and every project a
    /// copy sits in.
    pub fn for_inventory(inventory: &Inventory) -> Self {
        let mut paths: Vec<&Path> = inventory.projects.iter().map(PathBuf::as_path).collect();
        for skill in &inventory.skills {
            for copy in &skill.deployments {
                if let RootScope::Project(project) = &copy.root.scope {
                    paths.push(project.0.as_path());
                }
            }
        }
        paths.sort_unstable();
        paths.dedup();
        let mut shared_folder_names = BTreeMap::new();
        for path in paths {
            *shared_folder_names.entry(folder_name(path)).or_insert(0) += 1;
        }
        Self {
            shared_folder_names,
        }
    }

    /// Names for `paths`, for a read that has no scan.
    pub fn for_paths(paths: &[PathBuf]) -> Self {
        let mut paths: Vec<&Path> = paths.iter().map(PathBuf::as_path).collect();
        paths.sort_unstable();
        paths.dedup();
        let mut shared_folder_names = BTreeMap::new();
        for path in paths {
            *shared_folder_names.entry(folder_name(path)).or_insert(0) += 1;
        }
        Self {
            shared_folder_names,
        }
    }

    /// The project's name in a label.
    pub fn project_label(&self, project: &Path) -> String {
        let name = folder_name(project);
        if self.shared_folder_names.get(&name).copied().unwrap_or(0) > 1 {
            project.display().to_string()
        } else {
            name
        }
    }

    pub(crate) fn scope_label(&self, scope: &RootScope) -> String {
        match scope {
            RootScope::Global => "global".to_owned(),
            RootScope::Project(project) => format!("project:{}", self.project_label(&project.0)),
        }
    }

    /// The `where` label of a root.
    pub fn root_label(&self, root: &RootRef) -> String {
        let place = self.scope_label(&root.scope);
        match &root.kind {
            RootKind::Universal => place,
            RootKind::Harness(folder) => format!("{place}/{}", folder.agent()),
            RootKind::Legacy(agent) => format!("{place}/{agent}"),
            RootKind::Parked => "parked".to_owned(),
            RootKind::PluginCache(agent) => format!("plugin/{agent}"),
        }
    }

    /// The `where` label of one copy. A parked copy names the agent whose
    /// own folder it came from, when it did.
    pub fn copy_label(&self, copy: &DeploymentDto) -> String {
        if copy.root.kind != RootKind::Parked {
            return self.root_label(&copy.root);
        }
        let origin = copy.parked_origin.as_ref();
        match origin.and_then(|origin| origin.kind.owner()) {
            Some(agent) => format!("parked/{agent}"),
            None => "parked".to_owned(),
        }
    }
}

fn folder_name(path: &Path) -> String {
    path.file_name().map_or_else(
        || path.display().to_string(),
        |name| name.to_string_lossy().into_owned(),
    )
}
