// ============================================================================
// Skills Module - skill_usage_compare
// A thin adapter over the `usage` compare read the CLI and MCP share: how
// each agent uses each skill, and what to do about it.
// ============================================================================

use std::path::Path;

use skill_studio_core::agent::usage::{UsageAnswer, UsageRequest};
use skill_studio_core::identity::CorrelationId;
use skill_studio_core::ops::Operation;
use skill_studio_core::ports::{OpContext, Runtime};
use tauri::Manager;

use crate::timing_log::CommandError;

/// Every skill in one answer: its slow part reads all skills' text anyway.
#[tauri::command]
pub async fn skill_usage_compare(
    trace: crate::timing_log::IpcTrace,
    app: tauri::AppHandle,
) -> Result<UsageAnswer, String> {
    let cache = app
        .path()
        .app_data_dir()
        .ok()
        .map(|dir| dir.join("skill-uses.json"));
    crate::timing_log::time_core_command_blocking(&app, trace, "skill_usage_compare", move || {
        let home = dirs::home_dir().ok_or("Could not find home directory")?;
        // The projects the skill list shows, so every skill in it gets advice.
        let projects = super::skill_refresh::effective_project_paths(&home)?;
        let rt = super::core_runtime::build_runtime_for_projects(&projects)?;
        usage_compare(rt, cache.as_deref())
    })
    .await
}

fn usage_compare(rt: Runtime, cache: Option<&Path>) -> Result<UsageAnswer, CommandError> {
    let rt = super::core_runtime::for_read_only_command(rt);
    let ctx = OpContext::uncancellable(CorrelationId(ulid::Ulid::generate().to_string()));
    let request = UsageRequest {
        compare: true,
        ..UsageRequest::default()
    };
    let result = skill_studio_host::agent_reads::usage_compare_answer(&rt, &ctx, &request, cache);
    super::core_runtime::finish_core_command(Operation::SkillUsage, &rt, &ctx, result)
}

#[cfg(test)]
mod tests {
    use super::*;
    use skill_studio_core::agent::usage_compare::UsageAdvice;

    /// The app refreshes, the user edits a skill in an editor, and Home asks
    /// for advice again. The user typed each use of the skill, so the advice
    /// is to turn off use by the agent, until the edit does that. Fails if
    /// the read answers with the facts the refresh kept. Those are used only
    /// for folders unchanged for 2 s by ctime, which no program can set, so
    /// the test waits that long before the refresh and before the read.
    #[test]
    fn usage_compare_after_a_refresh_sees_a_skill_edited_on_disk() {
        let settle = || std::thread::sleep(std::time::Duration::from_millis(2_100));
        let dir = tempfile::tempdir().unwrap();
        let home = dir.path().canonicalize().unwrap();
        let _opencode_home = crate::skills::test_support::OpencodeHomeGuard::new(&home);
        let skill = home.join(".claude/skills/ship");
        std::fs::create_dir_all(&skill).unwrap();
        let write = |field: &str| {
            let text = format!("---\nname: ship\ndescription: Ships.\n{field}---\nBody.\n");
            std::fs::write(skill.join("SKILL.md"), text).unwrap();
        };
        write("");
        let transcripts = home.join(".claude/projects/-work");
        std::fs::create_dir_all(&transcripts).unwrap();
        let at = chrono::Utc::now().to_rfc3339();
        for session in 0..3 {
            let use_ = serde_json::json!({
                "type": "user", "timestamp": at, "sessionId": format!("s{session}"),
                "message": {"role": "user", "content": "<command-name>/ship</command-name>"},
            });
            let file = transcripts.join(format!("s{session}.jsonl"));
            std::fs::write(file, format!("{use_}\n")).unwrap();
        }
        settle();
        let update_checks = home.join("data/update-check.json");
        let scan = super::super::skill_refresh::core_scan_installed_skills(
            &home,
            &[],
            &update_checks,
            &[],
        );
        assert_eq!(scan.skills.len(), 1, "the refresh did not find the skill");
        let advice = || {
            let rt = super::super::core_runtime::build_runtime_for_projects_at(
                &home,
                &home.join("data"),
                Vec::new(),
                &[],
            )
            .unwrap();
            let answer = usage_compare(rt, None).unwrap();
            answer.rows[0].compare.as_ref().unwrap().advice
        };
        assert_eq!(advice(), UsageAdvice::ManualOnly);

        write("disable-model-invocation: true\n");
        settle();

        assert_eq!(advice(), UsageAdvice::Keep);
    }
}
