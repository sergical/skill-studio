//! The manual or automatic setting in a skill's own files, told apart from
//! the skill's text and kept through an update.
//!
//! Nothing is stored. The setting is read from `SKILL.md` and
//! `agents/openai.yaml` before the update. It is the person's choice when it
//! differs from what the skill's source said at the installed version, and
//! only then is it written into the new files. A person's edits are found by
//! comparing hashes with the source, so the setting is left out by hashing
//! the folder with each text those two files can have had before the setting
//! was changed.

use std::path::{Path, PathBuf};

use crate::dotagents_ledger::DotagentsSkill;
use crate::dto::{InstallMethod, UpdateRequest};
use crate::error::{CoreError, ErrorCode};
use crate::events::{EventFilter, EventKind};
use crate::frontmatter::{invocation_policy, parse_frontmatter, InvocationPolicy};
use crate::identity::{PlanId, RootScope, SkillName};
use crate::invocation::{
    codex_yaml_before_invocation_edit, codex_yaml_is_manual, opencode_autoinvoke,
    skill_md_before_invocation_edit,
};
use crate::ops_invocation::{plan_setting_writes, write_setting};
use crate::ports::{MutationSession, OpContext, Runtime, ScopeFs};
use crate::tree_hash::StandIns;

const CODEX_YAML: &str = "agents/openai.yaml";

/// Length of a hex SHA-256, the skills CLI's own folder hash. A Git tree
/// hash is shorter.
const FOLDER_HASH_HEX_LEN: usize = 64;

/// Who may start a skill, as its own files say.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct InvocationSetting {
    /// From `SKILL.md`.
    pub policy: InvocationPolicy,
    /// `SKILL.md`'s own key for `OpenCode`, when it has one.
    opencode: Option<bool>,
    /// From `agents/openai.yaml`.
    pub codex_manual: bool,
}

impl InvocationSetting {
    /// What an `invocation` edit to `policy` writes.
    pub fn of_policy(policy: InvocationPolicy) -> Self {
        Self {
            policy,
            opencode: None,
            codex_manual: policy == InvocationPolicy::UserOnly,
        }
    }

    /// `None` when either text cannot be read as YAML.
    fn of_texts(skill_md: &str, codex_yaml: Option<&str>) -> Option<Self> {
        let parsed = parse_frontmatter(skill_md);
        let frontmatter = parsed.as_frontmatter()?;
        Some(Self {
            policy: invocation_policy(Some(frontmatter)).0,
            opencode: opencode_autoinvoke(frontmatter),
            codex_manual: codex_yaml_is_manual(codex_yaml.unwrap_or_default()).ok()?,
        })
    }
}

/// The two files of `folder` that hold the setting. `None` without a
/// readable `SKILL.md`.
fn setting_texts(fs: &dyn ScopeFs, folder: &Path) -> Option<(String, Option<String>)> {
    let read = |name: &str| {
        let bytes = fs.read_capped(&folder.join(name), crate::ops::SKILL_MD_MAX_BYTES);
        String::from_utf8(bytes.ok()?).ok()
    };
    Some((read("SKILL.md")?, read(CODEX_YAML)))
}

fn read_setting(fs: &dyn ScopeFs, folder: &Path) -> Option<InvocationSetting> {
    let (skill_md, codex_yaml) = setting_texts(fs, folder)?;
    InvocationSetting::of_texts(&skill_md, codex_yaml.as_deref())
}

/// What the two files of `folder` can have held before the setting was
/// changed, and the setting they had. As they are now comes first.
fn before_setting_change(fs: &dyn ScopeFs, folder: &Path) -> Vec<(InvocationSetting, StandIns)> {
    let Some((skill_md, codex_yaml)) = setting_texts(fs, folder) else {
        return Vec::new();
    };
    let codex_yamls = codex_yaml.map_or_else(
        || vec![None],
        |yaml| codex_yaml_before_invocation_edit(&yaml),
    );
    let mut before = Vec::new();
    for skill_md in skill_md_before_invocation_edit(&skill_md) {
        for codex_yaml in &codex_yamls {
            let setting = InvocationSetting::of_texts(&skill_md, codex_yaml.as_deref());
            before.extend(setting.map(|setting| {
                let skill_md = Some(skill_md.clone().into_bytes());
                let codex_yaml = codex_yaml.clone().map(String::into_bytes);
                let stand_ins = StandIns::from([
                    ("SKILL.md".into(), skill_md),
                    (CODEX_YAML.into(), codex_yaml),
                ]);
                (setting, stand_ins)
            }));
        }
    }
    before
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
/// the manual or automatic setting. A 64-digit hash is the skills CLI's
/// folder hash, any other a Git tree hash.
pub(crate) fn is_source_apart_from_setting(
    fs: &dyn ScopeFs,
    folder: &Path,
    source_hash: &str,
) -> Result<bool, CoreError> {
    if folder_hash(fs, folder, source_hash.len(), &StandIns::new())? == source_hash {
        return Ok(true);
    }
    Ok(before_setting_change(fs, folder)
        .iter()
        .skip(1)
        .any(|(_, stand_ins)| {
            folder_hash(fs, folder, source_hash.len(), stand_ins)
                .is_ok_and(|hash| hash == source_hash)
        }))
}

/// The installed version of a skill, for asking what its source said there.
enum InstalledVersion {
    /// The hash the skills CLI recorded.
    Hash(String),
    /// The row of `agents.lock`; its source has the hash.
    Dotagents(DotagentsSkill),
    Unknown,
}

struct FolderSetting {
    folder: PathBuf,
    setting: InvocationSetting,
    version: InstalledVersion,
    /// The folder's hash with each of [`before_setting_change`], taken while
    /// the old files are there.
    before_change: Vec<(String, InvocationSetting)>,
}

/// The settings in the folders an update replaces, read before it runs.
pub(crate) struct SettingsBeforeUpdate {
    scope: RootScope,
    folders: Vec<FolderSetting>,
}

fn dotagents_rows(rt: &Runtime, scope: &RootScope) -> Vec<DotagentsSkill> {
    let project = match scope {
        RootScope::Global => None,
        RootScope::Project(project) => Some(project.0.as_path()),
    };
    let dir = crate::dotagents_ledger::dotagents_dir(&rt.scope.home.lexical, project);
    crate::dotagents_ledger::read_dotagents_ledger(rt.ports.fs.as_ref(), &dir).unwrap_or_default()
}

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
            InstallMethod::Dotagents => dotagents_rows(rt, &req.scope),
            InstallMethod::SkillsSh => Vec::new(),
            InstallMethod::Copy => {
                return Self {
                    scope: req.scope.clone(),
                    folders: Vec::new(),
                }
            }
        };
        let folders = folders
            .iter()
            .filter_map(|folder| {
                let texts = before_setting_change(fs, folder);
                // Without any of the keys, the person has chosen nothing.
                let (&(setting, _), true) = (texts.first()?, texts.len() > 1) else {
                    return None;
                };
                let version = match &recorded {
                    Some(hash) => InstalledVersion::Hash(hash.clone()),
                    None => rows
                        .iter()
                        .find(|row| Some(row.name.as_str()) == skill_name(folder))
                        .map_or(InstalledVersion::Unknown, |row| {
                            InstalledVersion::Dotagents(row.clone())
                        }),
                };
                // dotagents' sources answer with Git tree hashes.
                let hash_len = recorded.as_ref().map_or(0, String::len);
                Some(FolderSetting {
                    before_change: texts
                        .iter()
                        .filter_map(|(setting, stand_ins)| {
                            let hash = folder_hash(fs, folder, hash_len, stand_ins).ok()?;
                            Some((hash, *setting))
                        })
                        .collect(),
                    folder: folder.clone(),
                    setting,
                    version,
                })
            })
            .collect();
        Self {
            scope: req.scope.clone(),
            folders,
        }
    }

    /// Writes each setting that the person had chosen into the new files,
    /// where the update changed it. `finished` says that the tool succeeded.
    /// Runs before the update's row is finished, so its Undo covers it.
    pub fn keep(
        &self,
        rt: &Runtime,
        ctx: &OpContext,
        session: &MutationSession,
        finished: bool,
    ) -> Result<(), CoreError> {
        let fs = rt.ports.fs.as_ref();
        let changed: Vec<&FolderSetting> = self
            .folders
            .iter()
            .filter(|before| {
                fs.symlink_metadata(&before.folder).is_ok()
                    && read_setting(fs, &before.folder) != Some(before.setting)
            })
            .collect();
        if changed.is_empty() {
            return Ok(());
        }
        let source_hashes = self.dotagents_source_hashes(rt, ctx, &changed, finished);
        let mut result = Ok(());
        for (before, asked) in changed.into_iter().zip(source_hashes) {
            let source_hash = match (&before.version, &asked) {
                (InstalledVersion::Hash(hash), _) | (_, SourceAnswer::Hash(hash)) => Some(hash),
                _ => None,
            };
            let source_setting = before
                .before_change
                .iter()
                .find(|(hash, _)| Some(hash) == source_hash);
            let chosen = match (asked, source_setting) {
                // The new files are the old source's, so the change was the person's.
                (SourceAnswer::SameVersion, _) => true,
                (_, Some((_, source))) => *source != before.setting,
                // The text was edited too, or the source gave no answer.
                (_, None) => Self::set_in_skill_studio(rt, session, before)?,
            };
            if chosen {
                let kept = write_kept_setting(rt, session, before);
                result = result.and(kept);
            }
        }
        result
    }

    /// Whether the last setting that Skill Studio wrote to this folder, and
    /// that was not undone, is the one it had.
    fn set_in_skill_studio(
        rt: &Runtime,
        session: &MutationSession,
        before: &FolderSetting,
    ) -> Result<bool, CoreError> {
        let fs = rt.ports.fs.as_ref();
        let real = fs.canonicalize(&before.folder).ok();
        let rows = session.store.list(&EventFilter {
            skill: skill_name(&before.folder).map(|name| SkillName(name.to_owned())),
            limit: 100,
            after: None,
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
                    path.starts_with(&before.folder)
                        || real.as_ref().is_some_and(|real| path.starts_with(real))
                })
        });
        Ok(last.is_some_and(|row| {
            serde_json::from_value::<InvocationPolicy>(row.payload["policy"].clone())
                .is_ok_and(|policy| policy == before.setting.policy)
        }))
    }

    /// What the source of each of `changed` had at the version that was
    /// installed. Asks each source once, and only for skills that dotagents
    /// moved to another commit.
    fn dotagents_source_hashes(
        &self,
        rt: &Runtime,
        ctx: &OpContext,
        changed: &[&FolderSetting],
        finished: bool,
    ) -> Vec<SourceAnswer> {
        let mut answers: Vec<_> = changed.iter().map(|_| SourceAnswer::NotKnown).collect();
        let mut by_commit = std::collections::BTreeMap::<_, Vec<_>>::new();
        let mut rows_now = None;
        for (index, before) in changed.iter().enumerate() {
            let InstalledVersion::Dotagents(row) = &before.version else {
                continue;
            };
            let Some(commit) = &row.installed_commit else {
                continue;
            };
            let same_version = |now: &DotagentsSkill| {
                now.name == row.name
                    && now.source == row.source
                    && now.path == row.path
                    && now.installed_commit == row.installed_commit
            };
            let now = rows_now.get_or_insert_with(|| dotagents_rows(rt, &self.scope));
            if finished && now.iter().any(same_version) {
                answers[index] = SourceAnswer::SameVersion;
                continue;
            }
            let url = match &row.resolved_url {
                Some(url) => Ok(url.clone()),
                None => crate::ops_fork::scope_git(&row.source),
            };
            if let Ok(url) = url {
                let skills = by_commit.entry((url, commit.clone())).or_default();
                skills.push((index, row.path.as_str()));
            }
        }
        for ((url, commit), skills) in by_commit {
            let paths: Vec<&str> = skills.iter().map(|(_, path)| *path).collect();
            let trees = rt.fork_remote.as_ref().and_then(|remote| {
                remote
                    .trees_at(&url, &paths, &commit, ctx.cancel.as_ref())
                    .ok()
            });
            for ((index, _), tree) in skills.into_iter().zip(trees.into_iter().flatten()) {
                answers[index] = SourceAnswer::Hash(tree);
            }
        }
        answers
    }
}

enum SourceAnswer {
    /// The update left the skill at the version it had.
    SameVersion,
    Hash(String),
    NotKnown,
}

fn write_kept_setting(
    rt: &Runtime,
    session: &MutationSession,
    before: &FolderSetting,
) -> Result<(), CoreError> {
    let fs = rt.ports.fs.as_ref();
    let write = || {
        let dir = fs
            .canonicalize(&before.folder)
            .map_err(|e| CoreError::io(&before.folder, e))?;
        crate::ports::confine(&rt.scope, fs, &dir)?;
        let writes = plan_setting_writes(fs, &dir, before.setting)?;
        let plan_id = PlanId(rt.ports.ids.next_event_id().0);
        write_setting(rt, session, plan_id, &dir, writes)
    };
    write().map_err(|error| {
        let skill = skill_name(&before.folder).unwrap_or_default();
        CoreError::new(
            ErrorCode::Incomplete,
            format!(
                "{skill} was updated, but its manual or automatic setting could not be kept: {}",
                error.message
            ),
        )
        .at(&before.folder)
    })
}
