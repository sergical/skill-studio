//! The manual or automatic setting in a skill's own files, told apart from
//! the skill's text and kept through an update.
//!
//! Nothing is stored. A folder differs from its source only in the setting
//! when Skill Studio's own invocation edit, run on the source's files, gives
//! exactly the files that are there. Any other difference is a person's edit.
//! The setting is the person's choice when the source said something else at
//! the installed version, and only then is it written into the new files.
//! When a text edit hides what the source said, the last setting made in
//! Skill Studio is kept, even if it had only put the author's setting back.

use std::path::{Path, PathBuf};

use crate::dto::{InstallMethod, UpdateRequest};
use crate::error::{CoreError, ErrorCode};
use crate::events::{EventFilter, EventKind};
use crate::frontmatter::{invocation_policy, parse_frontmatter, InvocationPolicy};
use crate::identity::{PlanId, RootScope, SkillName};
use crate::invocation::before_invocation_edit;
use crate::ops_invocation::{plan_setting_writes, write_setting};
use crate::ports::{MutationSession, OpContext, Runtime, ScopeFs};
use crate::tree_hash::StandIns;

const CODEX_YAML: &str = "agents/openai.yaml";

/// Length of a hex SHA-256, the skills CLI's own folder hash. A Git tree
/// hash is shorter.
const FOLDER_HASH_HEX_LEN: usize = 64;

/// The setting in `folder`, and what its two files can have held before
/// invocation edits, each with whether it was another setting. `None` without
/// a readable `SKILL.md`.
fn before_setting_change(
    fs: &dyn ScopeFs,
    folder: &Path,
) -> Option<(InvocationPolicy, Vec<(StandIns, bool)>)> {
    let read = |name: &str| {
        let bytes = fs.read_capped(&folder.join(name), crate::ops::SKILL_MD_MAX_BYTES);
        String::from_utf8(bytes.ok()?).ok()
    };
    let (skill_md, codex_yaml) = (read("SKILL.md")?, read(CODEX_YAML));
    let policy = invocation_policy(parse_frontmatter(&skill_md).as_frontmatter()).0;
    let before = before_invocation_edit(&skill_md, codex_yaml.as_deref())
        .into_iter()
        .map(|before| {
            let stand_ins = StandIns::from([
                ("SKILL.md".into(), Some(before.skill_md.into_bytes())),
                (CODEX_YAML.into(), before.codex_yaml.map(String::into_bytes)),
            ]);
            (stand_ins, before.other_setting)
        })
        .collect();
    Some((policy, before))
}

fn folder_hash(
    fs: &dyn ScopeFs,
    folder: &Path,
    hash_len: usize,
    stand_ins: &StandIns,
) -> Result<String, CoreError> {
    if hash_len == FOLDER_HASH_HEX_LEN {
        crate::pack::skills_cli_folder_hash_with_stand_ins(fs, folder, stand_ins)
    } else {
        crate::tree_hash::tree_hash_with_stand_ins(fs, folder, stand_ins)
    }
}

/// Whether `folder` holds the files that hash to `source_hash`, leaving out
/// the manual or automatic setting and a fork's note. A 64-digit hash is the
/// skills CLI's folder hash, any other a Git tree hash.
pub(crate) fn is_source_apart_from_setting(
    fs: &dyn ScopeFs,
    folder: &Path,
    source_hash: &str,
) -> Result<bool, CoreError> {
    let hash_is_source = |stand_ins: &StandIns| {
        folder_hash(fs, folder, source_hash.len(), stand_ins).map(|hash| hash == source_hash)
    };
    let note = PathBuf::from(crate::fork_note::FORK_NOTE);
    let has_note = fs.symlink_metadata(&folder.join(&note)).is_ok();
    let is_source = |stand_ins: &StandIns| {
        let mut without_note = stand_ins.clone();
        without_note.insert(note.clone(), None);
        Ok(hash_is_source(stand_ins)? || (has_note && hash_is_source(&without_note)?))
    };
    if is_source(&StandIns::new())? {
        return Ok(true);
    }
    let before = before_setting_change(fs, folder).map_or_else(Vec::new, |(_, before)| before);
    Ok(before
        .iter()
        .any(|(stand_ins, _)| is_source(stand_ins).unwrap_or(false)))
}

struct FolderSetting {
    folder: PathBuf,
    policy: InvocationPolicy,
    /// The hash the skills CLI recorded for the installed files.
    recorded: Option<String>,
    /// For dotagents, which records no hash: the source's URL, the skill's
    /// folder in it, and the installed commit.
    source: Option<(String, String, String)>,
    /// The folder's hash before each possible invocation edit, taken while the
    /// old files are there, and whether the setting was another one then.
    before: Vec<(String, bool)>,
}

/// The settings in the folders an update replaces, read before it runs.
pub(crate) struct SettingsBeforeUpdate(Vec<FolderSetting>);

/// Where an update holds the new files of a live folder before it replaces it.
pub(crate) type StagedFolder<'a> = dyn Fn(&Path) -> Result<PathBuf, CoreError> + 'a;

fn skill_name(folder: &Path) -> Option<&str> {
    folder.file_name()?.to_str()
}

impl SettingsBeforeUpdate {
    /// `lock_row` is the skill's row in the skills CLI's lock file.
    pub fn read(
        rt: &Runtime,
        req: &UpdateRequest,
        lock_row: Option<&serde_json::Value>,
        folders: &[PathBuf],
    ) -> Self {
        let fs = rt.ports.fs.as_ref();
        let recorded = lock_row.and_then(|row| {
            let hash = row.get("skillFolderHash").or(row.get("computedHash"))?;
            hash.as_str().map(str::to_owned)
        });
        let rows = match req.method {
            InstallMethod::Dotagents => {
                let project = match &req.scope {
                    RootScope::Global => None,
                    RootScope::Project(project) => Some(project.0.as_path()),
                };
                let dir = crate::dotagents_ledger::dotagents_dir(&rt.scope.home.lexical, project);
                crate::dotagents_ledger::read_dotagents_ledger(fs, &dir).unwrap_or_default()
            }
            InstallMethod::SkillsSh => Vec::new(),
            InstallMethod::Copy => return Self(Vec::new()),
        };
        let source = |folder: &Path| {
            let row = rows
                .iter()
                .find(|row| Some(row.name.as_str()) == skill_name(folder))?;
            let url = row.git_url()?.to_owned();
            Some((url, row.path.clone(), row.installed_commit.clone()?))
        };
        let hash_len = recorded.as_ref().map_or(0, String::len);
        let setting = |folder: &PathBuf| {
            let (policy, before) = before_setting_change(fs, folder)?;
            // Else no invocation edit can have made these files.
            before
                .iter()
                .any(|(_, other)| *other)
                .then(|| FolderSetting {
                    folder: folder.clone(),
                    policy,
                    recorded: recorded.clone(),
                    source: source(folder),
                    before: before
                        .iter()
                        .filter_map(|(stand_ins, other)| {
                            let hash = folder_hash(fs, folder, hash_len, stand_ins).ok()?;
                            Some((hash, *other))
                        })
                        .collect(),
                })
        };
        Self(folders.iter().filter_map(setting).collect())
    }

    /// Writes each setting that the person had chosen into the new files,
    /// where they say something else. Runs before the update's row is
    /// finished, so its Undo covers it.
    pub fn keep(
        &self,
        rt: &Runtime,
        ctx: &OpContext,
        session: &MutationSession,
        staged_folder: Option<&StagedFolder<'_>>,
    ) -> Result<(), CoreError> {
        let mut result = Ok(());
        for before in &self.0 {
            let fs = rt.ports.fs.as_ref();
            let folder = staged_folder.map_or(Ok(before.folder.clone()), |at| at(&before.folder));
            let Ok(Ok(dir)) = folder.map(|folder| fs.canonicalize(&folder)) else {
                continue;
            };
            let writes = plan_setting_writes(fs, &dir, before.policy);
            if writes.as_ref().is_ok_and(Vec::is_empty) || !before.is_a_choice(rt, ctx, session)? {
                continue;
            }
            let kept = writes.and_then(|writes| {
                crate::ports::confine(&rt.scope, fs, &dir)?;
                let plan_id = PlanId(rt.ports.ids.next_event_id().0);
                write_setting(rt, session, plan_id, &dir, writes)
            });
            result = result.and(kept.map_err(|error| {
                let skill = skill_name(&before.folder).unwrap_or_default();
                let why = error.message;
                CoreError::new(
                    ErrorCode::Incomplete,
                    format!("{skill} was updated, but its manual or automatic setting could not be kept: {why}"),
                )
                .at(&before.folder)
            }));
        }
        result
    }
}

impl FolderSetting {
    /// Whether the person made this setting, and not the source.
    fn is_a_choice(
        &self,
        rt: &Runtime,
        ctx: &OpContext,
        session: &MutationSession,
    ) -> Result<bool, CoreError> {
        let source_hash = self.recorded.clone().or_else(|| {
            let (url, path, commit) = self.source.as_ref()?;
            let remote = rt.fork_remote.as_ref()?;
            let trees = remote.trees_at(url, &[path], commit, ctx.cancel.as_ref());
            trees.ok()?.pop()
        });
        self.before
            .iter()
            .find(|(hash, _)| Some(hash) == source_hash.as_ref())
            // The text was edited too, or the source gave no answer.
            .map_or_else(
                || self.set_in_skill_studio(rt, session),
                |(_, other)| Ok(*other),
            )
    }

    /// Whether the last setting that Skill Studio wrote to this folder, and
    /// that was not undone, is the one it had.
    fn set_in_skill_studio(
        &self,
        rt: &Runtime,
        session: &MutationSession,
    ) -> Result<bool, CoreError> {
        let real = rt.ports.fs.canonicalize(&self.folder).ok();
        let rows = session.store.list(&EventFilter {
            skill: skill_name(&self.folder).map(|name| SkillName(name.to_owned())),
            limit: 100,
            after: None,
            changes_only: false,
        })?;
        let last = rows.iter().find(|row| {
            let path = row
                .inverse
                .as_ref()
                .and_then(|inverse| inverse["path"].as_str());
            row.kind() == Some(EventKind::InvocationChange)
                && row.in_effect()
                && path.is_some_and(|path| {
                    let path = Path::new(path);
                    path.starts_with(&self.folder)
                        || real.as_ref().is_some_and(|real| path.starts_with(real))
                })
        });
        Ok(last.is_some_and(|row| {
            serde_json::from_value::<InvocationPolicy>(row.payload["policy"].clone())
                .is_ok_and(|policy| policy == self.policy)
        }))
    }
}
