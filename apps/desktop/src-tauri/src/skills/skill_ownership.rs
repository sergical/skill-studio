// ============================================================================
// Skills Module - skill_ownership
// Resolves skills.sh and dotagents ownership against the matching
// scope/root/ledger entry. Same-named deployments elsewhere do not inherit
// ownership. Aggregate grouping by skill name stays presentation-only.
// ============================================================================

use std::collections::HashMap;
use std::path::{Path, PathBuf};

use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

use skill_studio_core::dotagents_ledger::{self, DotagentsSkill};
use skill_studio_core::lock_file::{self, SkillLockFile};

use super::skill_deployment::encode_id_path;
use super::skill_dto::InstallScope;

/// The owner allowed to change a deployment. Read-only kinds use `None`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default, JsonSchema)]
#[serde(rename_all = "kebab-case")]
pub enum LifecycleOwnerKind {
    SkillsSh,
    Dotagents,
    Copy,
    Fork,
    Plugin,
    InRepo,
    #[default]
    Manual,
    WildcardDotagents,
    Ambiguous,
}

impl LifecycleOwnerKind {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::SkillsSh => "skills-sh",
            Self::Dotagents => "dotagents",
            Self::Copy => "copy",
            Self::Fork => "fork",
            Self::Plugin => "plugin",
            Self::InRepo => "in-repo",
            Self::Manual => "manual",
            Self::WildcardDotagents => "wildcard-dotagents",
            Self::Ambiguous => "ambiguous",
        }
    }

    /// True when Skill Studio may run an owner adapter against this kind.
    pub fn is_mutable(self) -> bool {
        matches!(
            self,
            Self::SkillsSh | Self::Dotagents | Self::Copy | Self::Fork
        )
    }
}

/// One ledger that can own Universal deployments in a given `.agents` root.
#[derive(Debug, Clone)]
pub struct OwnershipLedgers {
    pub agents_dir: PathBuf,
    pub scope: InstallScope,
    pub project_path: Option<PathBuf>,
    pub lock: SkillLockFile,
    pub dotagents: Vec<DotagentsSkill>,
    /// The skills.sh lock for this root exists but could not be read or
    /// parsed, so `lock` may be missing skills.
    pub lock_failed: bool,
    /// The dotagents ledger for this root exists but could not be read or
    /// parsed, so `dotagents` may be missing skills, and a `lock` entry it
    /// would have shadowed may be stale.
    pub ledger_error: Option<skill_studio_core::ErrorEntry>,
}

/// Load the home Universal ledger (`~/.agents`) plus one ledger per project
/// that has `<project>/agents.toml`, `<project>/agents.lock` (where dotagents
/// puts its project files), or `.agents/.skill-lock.json`.
pub fn load_ownership_ledgers(home: &Path, project_paths: &[PathBuf]) -> Vec<OwnershipLedgers> {
    let mut out = vec![read_ledgers(
        home,
        home.join(".agents"),
        &skill_studio_host::global_lock_file_path(home),
        InstallScope::Global,
        None,
    )];
    for project in project_paths {
        let agents_dir = project.join(".agents");
        let dotagents_dir = dotagents_ledger::dotagents_dir(home, Some(project));
        if dotagents_dir.join("agents.toml").exists()
            || dotagents_dir.join("agents.lock").exists()
            || lock_file::lock_file_path_in(&agents_dir).exists()
        {
            let lock_path = lock_file::lock_file_path_in(&agents_dir);
            out.push(read_ledgers(
                home,
                agents_dir,
                &lock_path,
                InstallScope::Project,
                Some(project.clone()),
            ));
        }
    }
    out
}

/// The ledgers for one root. A file that exists but failed to read reads as
/// empty for discovery. Keep the dotagents error so an update can explain the refusal.
fn read_ledgers(
    home: &Path,
    agents_dir: PathBuf,
    lock_path: &Path,
    scope: InstallScope,
    project_path: Option<PathBuf>,
) -> OwnershipLedgers {
    let fs = skill_studio_host::RealFs::new();
    let lock = lock_file::read_lock_file(&fs, lock_path);
    let (dotagents, ledger_error) = match read_dotagents_skills(home, project_path.as_deref()) {
        Ok(skills) => (skills, None),
        Err(error) => (Vec::new(), Some(error)),
    };
    let lock_failed = lock.is_err();
    OwnershipLedgers {
        agents_dir,
        scope,
        project_path,
        lock: lock.unwrap_or(SkillLockFile {
            version: 3,
            skills: HashMap::new(),
        }),
        dotagents,
        lock_failed,
        ledger_error,
    }
}

pub(super) fn read_dotagents_skills(
    home: &Path,
    project: Option<&Path>,
) -> Result<Vec<DotagentsSkill>, skill_studio_core::ErrorEntry> {
    let dir = dotagents_ledger::dotagents_dir(home, project);
    dotagents_ledger::read_dotagents_ledger(&skill_studio_host::RealFs, &dir)
        .map_err(|error| error.sanitized(&home))
}

pub fn owner_id_for(ledger: &OwnershipLedgers, name: &str) -> String {
    match (&ledger.scope, &ledger.project_path) {
        (InstallScope::Global, _) => format!("owner:v1/global/{name}"),
        (InstallScope::Project, Some(path)) => {
            format!(
                "owner:v1/project/{}/{}",
                encode_id_path(&path.to_string_lossy()),
                name
            )
        }
        (InstallScope::Project, None) => format!("owner:v1/project/-/{name}"),
    }
}

/// Parse `owner:v1/global/<name>` or `owner:v1/project/<encoded>/<name>`.
pub fn parse_owner_id(id: &str) -> Option<ParsedOwnerId> {
    let rest = id.strip_prefix("owner:v1/")?;
    if let Some(name) = rest.strip_prefix("global/") {
        return Some(ParsedOwnerId {
            scope: InstallScope::Global,
            project_path: None,
            name: name.to_string(),
        });
    }
    let rest = rest.strip_prefix("project/")?;
    let (encoded, name) = rest.rsplit_once('/')?;
    let project_path = if encoded == "-" {
        None
    } else {
        Some(encoded.replace("%2F", "/").replace("%25", "%"))
    };
    Some(ParsedOwnerId {
        scope: InstallScope::Project,
        project_path,
        name: name.to_string(),
    })
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ParsedOwnerId {
    pub scope: InstallScope,
    pub project_path: Option<String>,
    pub name: String,
}
