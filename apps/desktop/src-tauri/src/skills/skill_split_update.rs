// ============================================================================
// Skill Studio - Update for split copies
// Fetches a split skill's new version once into a scratch folder, then hands
// the files to `ops::update_split_copies`, which writes every live copy.
// ============================================================================

use std::path::Path;

use skill_studio_core::dto::InstallFile;
use skill_studio_core::error::ErrorCode;
use skill_studio_core::identity::{RootScope, SkillName};
use skill_studio_core::lock_file;
use skill_studio_core::ops;
use skill_studio_core::ports::{OpContext, Runtime};
use skill_studio_core::{SplitCopiesOutcome, SplitCopiesUpdate};

use super::github_lookup::{CommitLookup, TreeLookup};
use super::skill_deployment::SkillDestination;
use super::skill_dto::{ParsedSkillSource, ParsedSkillSourceKind};
use super::skill_fork::UpstreamFetch;
use super::skill_install::gather_copy_files;

/// The source of `name` as `npx skills` recorded it. A split leaves that
/// lock row alone, so it still names where the copies came from.
fn source_from_lock(
    home: &Path,
    name: &str,
    allowed: bool,
) -> Result<ParsedSkillSource, crate::timing_log::CommandError> {
    let fs = skill_studio_host::RealFs::new();
    let lock = lock_file::read_lock_file(&fs, &skill_studio_host::global_lock_file_path(home))
        .map_err(|e| e.to_string())?;
    let entry = lock
        .skills
        .get(name)
        .ok_or_else(|| format!("`{name}` has no source on record, so it cannot be updated"))?;
    if !allowed && skill_studio_core::reported_sources::reported(&entry.source) {
        return Err(skill_studio_core::reported_sources::update_refused(true).into());
    }
    if entry.source_type != "github" {
        return Err(format!(
            "`{name}` is not hosted on GitHub; only GitHub sources can update split copies"
        )
        .into());
    }
    let repo = skill_studio_core::dotagents_ledger::github_repo_from_source(&entry.source)
        .ok_or_else(|| format!("Could not determine {name}'s GitHub repo from its source"))?;
    let skill_path = entry.skill_path.clone().unwrap_or_default();
    let path = skill_path
        .strip_suffix("/SKILL.md")
        .unwrap_or(&skill_path)
        .to_string();
    Ok(ParsedSkillSource {
        kind: ParsedSkillSourceKind::Github,
        repo: Some(repo),
        path: Some(path).filter(|p| !p.is_empty()),
        git_ref: None,
        skill_name: Some(name.to_string()),
        url: None,
        local_path: None,
    })
}

/// Only a global per-harness copy takes part in a split update; any other
/// copy has no split to update, so the user gets a plain reason.
pub(crate) fn check_split_deployment(
    scope: &str,
    destination: SkillDestination,
) -> Result<(), String> {
    if scope == "global" && destination == SkillDestination::PerHarness {
        return Ok(());
    }
    Err("Update works for split copies in your home folder only. \
         This copy is not one, so it was left as it is."
        .to_string())
}

/// Fetches `name`'s new version once, then writes it to every live split
/// copy. Nothing is written to an agent folder unless the fetch succeeded.
pub(crate) fn update_split_skill(
    rt: &Runtime,
    ctx: &OpContext,
    name: &str,
    allowed: bool,
    fetch: &dyn UpstreamFetch,
    lookup: &dyn CommitLookup,
    tree: &dyn TreeLookup,
) -> Result<SplitCopiesOutcome, crate::timing_log::CommandError> {
    let home = &rt.scope.home.lexical;
    let source = source_from_lock(home, name, allowed)?;
    // Read before the files, so a commit that lands in between leaves the
    // update offered again rather than hidden.
    let lock_folder_hash = {
        let repo = source.repo.as_deref().unwrap_or_default();
        let path = source.path.as_deref().unwrap_or_default();
        // Best effort: without it the copies still update and the lock row
        // stays as it is, so the next update check offers Update again.
        tree.tree_shas_at_head_uncached(repo)
            .ok()
            .and_then(|shas| shas.get(path).cloned())
    };
    let files: Vec<InstallFile> = gather_copy_files(&source, home, home, fetch, lookup, None)?;
    ops::update_split_copies(
        rt,
        ctx,
        &SplitCopiesUpdate {
            skill: SkillName(name.to_string()),
            scope: RootScope::Global,
            files,
            lock_folder_hash,
        },
    )
    .map_err(crate::timing_log::CommandError::from)
}

/// `Ok` when every live copy updated, otherwise the plain sentence the
/// toast shows: how many copies updated and why each other one was left.
pub(crate) fn split_update_result(
    name: &str,
    outcome: &SplitCopiesOutcome,
) -> Result<(), crate::timing_log::CommandError> {
    if outcome.updated.is_empty() && outcome.refused.is_empty() {
        return Err(crate::timing_log::CommandError::with_code(
            ErrorCode::AmbiguousTarget,
            format!("No copies of {name} are live to update. Each one is parked or turned off."),
        ));
    }
    if outcome.refused.is_empty() {
        return Ok(());
    }
    let left: Vec<String> = outcome
        .refused
        .iter()
        .map(|(path, reason)| format!("{}: {reason}", path.display()))
        .collect();
    Err(crate::timing_log::CommandError::with_code(
        outcome.copy_error_code.unwrap_or(ErrorCode::DriftConflict),
        format!(
            "Updated {} of {} copies of {name}. Left alone - {}",
            outcome.updated.len(),
            outcome.updated.len() + outcome.refused.len(),
            left.join("; ")
        ),
    ))
}

#[cfg(test)]
mod tests {
    use super::*;
    use skill_studio_core::dto::{ScanRequest, SplitRequest};
    use skill_studio_core::identity::{AgentId, RootKind};

    const SKILL_V1: &str = "---\nname: gamma\ndescription: split me\n---\nBody at v1.\n";

    /// Writes the new version where the real fetch would, and counts calls.
    struct FixtureFetch(std::sync::atomic::AtomicUsize);
    impl UpstreamFetch for FixtureFetch {
        fn fetch_skill_dir(
            &self,
            repo: &str,
            path: &str,
            _commit: &str,
            into: &Path,
        ) -> Result<(), String> {
            assert_eq!((repo, path), ("acme/skills", "skills/gamma"));
            self.0.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
            std::fs::write(
                into.join("SKILL.md"),
                SKILL_V1.replace("Body at v1", "Body at v2"),
            )
            .map_err(|e| e.to_string())
        }
    }

    struct FixtureLookup;
    impl CommitLookup for FixtureLookup {
        fn latest_commit(
            &self,
            _repo: &str,
            _path: &str,
            _until: Option<&str>,
        ) -> Result<Option<(String, String)>, String> {
            Ok(Some(("c0ffee".into(), "2026-01-01T00:00:00Z".into())))
        }
    }

    struct FixtureTree;
    impl TreeLookup for FixtureTree {
        fn tree_shas_at_head_uncached(
            &self,
            repo: &str,
        ) -> Result<std::collections::HashMap<String, String>, String> {
            assert_eq!(repo, "acme/skills");
            Ok([("skills/gamma".to_string(), "tree-v2".to_string())].into())
        }
    }

    /// A temp home whose `gamma` skill (lock row: github `acme/skills`) was
    /// split into Claude Code, Codex and pi copies.
    fn split_home() -> (tempfile::TempDir, Runtime) {
        let tmp = tempfile::tempdir().unwrap();
        let home = tmp.path();
        let dir = home.join(".agents/skills/gamma");
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join("SKILL.md"), SKILL_V1).unwrap();
        std::fs::write(
            home.join(".agents/.skill-lock.json"),
            serde_json::json!({
                "version": 3,
                "skills": {"gamma": {
                    "source": "acme/skills",
                    "sourceType": "github",
                    "sourceUrl": "https://github.com/acme/skills",
                    "skillPath": "skills/gamma/SKILL.md",
                    "skillFolderHash": "abc",
                    "installedAt": "2026-01-01T00:00:00Z",
                    "updatedAt": "2026-01-01T00:00:00Z",
                }}
            })
            .to_string(),
        )
        .unwrap();
        let rt = super::super::test_support::fixture_runtime(home);
        let id = ops::scan(&rt, &ctx(), &ScanRequest::default())
            .unwrap()
            .skills
            .iter()
            .find(|s| s.name.0 == "gamma")
            .unwrap()
            .deployments
            .iter()
            .find(|d| d.root.kind == RootKind::Universal)
            .unwrap()
            .id
            .clone();
        ops::split(
            &rt,
            &ctx(),
            &SplitRequest {
                deployment_id: id,
                harnesses: ["claude-code", "codex", "pi"]
                    .iter()
                    .map(|h| AgentId::parse(h).unwrap())
                    .collect(),
            },
        )
        .unwrap();
        (tmp, rt)
    }

    fn body(path: &Path) -> String {
        std::fs::read_to_string(path.join("SKILL.md")).unwrap()
    }

    fn ctx() -> OpContext {
        OpContext::uncancellable(skill_studio_core::identity::CorrelationId("t".to_string()))
    }

    /// Flow: Update a split skill with one live copy parked. Expect one
    /// fetch, the two live copies at v2, the parked copy still v1, and no
    /// shared folder. Catches an Update that fetches per copy, writes into
    /// a parked copy's old place, or recreates `~/.agents/skills/gamma`.
    #[test]
    fn update_fetches_once_and_writes_live_copies_but_not_the_parked_one() {
        let (tmp, rt) = split_home();
        let home = tmp.path();
        let parked = home.join(".agents/skills-parked/universal/gamma");
        std::fs::create_dir_all(parked.parent().unwrap()).unwrap();
        std::fs::rename(home.join(".codex/skills/gamma"), &parked).unwrap();
        let fetch = FixtureFetch(Default::default());
        let lock = home.join(".agents/.skill-lock.json");
        let original = std::fs::read_to_string(&lock).unwrap();
        std::fs::write(
            &lock,
            original.replace("acme/skills", "reported-source.example/skills"),
        )
        .unwrap();
        let refusal = update_split_skill(
            &rt,
            &ctx(),
            "gamma",
            false,
            &fetch,
            &FixtureLookup,
            &FixtureTree,
        )
        .unwrap_err();
        assert_eq!(refusal.code, Some(ErrorCode::ReportedSource));
        assert_eq!(fetch.0.load(std::sync::atomic::Ordering::SeqCst), 0);
        std::fs::write(&lock, original).unwrap();

        let outcome = update_split_skill(
            &rt,
            &ctx(),
            "gamma",
            false,
            &fetch,
            &FixtureLookup,
            &FixtureTree,
        )
        .unwrap();

        assert_eq!(fetch.0.load(std::sync::atomic::Ordering::SeqCst), 1);
        assert_eq!(outcome.updated.len(), 2, "{outcome:?}");
        assert!(body(&home.join(".claude/skills/gamma")).contains("Body at v2"));
        assert!(body(&home.join(".pi/agent/skills/gamma")).contains("Body at v2"));
        assert!(body(&parked).contains("Body at v1"));
        assert!(!home.join(".codex/skills/gamma").exists());
        assert!(!home.join(".agents/skills/gamma").exists());
        assert!(split_update_result("gamma", &outcome).is_ok());
    }

    /// Flow: a copy was edited after the split, then Update runs. Expect the
    /// edited copy kept, the rest at v2, and a message that names the copy
    /// and says why. Catches an Update that overwrites local edits or hides
    /// the refusal from the user.
    #[test]
    fn update_reports_an_edited_copy_in_the_message_and_updates_the_rest() {
        let (tmp, rt) = split_home();
        let home = tmp.path();
        let edited = home.join(".pi/agent/skills/gamma");
        std::fs::write(
            edited.join("SKILL.md"),
            "---\nname: gamma\ndescription: mine\n---\nEdit.\n",
        )
        .unwrap();

        let outcome = update_split_skill(
            &rt,
            &ctx(),
            "gamma",
            false,
            &FixtureFetch(Default::default()),
            &FixtureLookup,
            &FixtureTree,
        )
        .unwrap();

        assert!(body(&edited).contains("Edit."));
        assert!(body(&home.join(".claude/skills/gamma")).contains("Body at v2"));
        let result = split_update_result("gamma", &outcome);
        let envelopes = sentry::test::with_captured_envelopes(|| {
            use crate::timing_log::CommandOutcome;
            use skill_studio_host::telemetry::{record_command, CommandSpan, Surface, Trigger};

            record_command(
                Surface::Desktop,
                "update_skill",
                CommandSpan::start(Trigger::User, None),
                10,
                result.failure(),
            );
        });
        assert!(envelopes.iter().all(|envelope| envelope.event().is_none()));
        let message = result.unwrap_err().message;
        assert!(message.contains("Updated 2 of 3"), "{message}");
        assert!(message.contains(".pi/agent/skills/gamma"), "{message}");
        assert!(message.contains("changes of its own"), "{message}");
    }

    /// Flow: Update on a copy that is not a global per-harness copy. Expect a
    /// plain-words error, and none for a global per-harness copy. Catches a
    /// project or Universal copy being updated as if it were a global split.
    #[test]
    fn only_a_global_per_harness_copy_is_routed_to_the_split_update() {
        assert!(check_split_deployment("global", SkillDestination::PerHarness).is_ok());
        for (scope, destination) in [
            ("project", SkillDestination::PerHarness),
            ("global", SkillDestination::Universal),
        ] {
            let message = check_split_deployment(scope, destination).unwrap_err();
            assert!(message.contains("home folder only"), "{message}");
        }
    }
}
