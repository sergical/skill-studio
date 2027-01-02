// Integration test binaries aren't covered by the lib crate's
// `cfg_attr(test, allow(...))`: this file compiles as its own crate.
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

//! Property tests for the use counts every surface shows. The same uses are
//! split by day, hour, agent, trigger and time window; for any history the
//! splits must agree (#757, #564), and the order in which session files were
//! read must not change a count.

use std::collections::BTreeSet;

use chrono::{DateTime, Duration, Utc};
use proptest::prelude::*;
use skill_studio_core::discovery_sources::DiscoverySources;
use skill_studio_core::project_repo::ProjectRepos;
use skill_studio_core::skill_uses::{
    skill_heatmap, skill_stats, SkillInvocation, SkillTrigger, SkillUseFilter,
};

fn now() -> DateTime<Utc> {
    "2026-11-21T12:34:56Z".parse().unwrap()
}

fn skill_use() -> impl Strategy<Value = SkillInvocation> {
    (
        prop::sample::select(vec!["review", "deploy", "pack:review", "gone"]),
        prop::sample::select(vec!["claude-code", "codex", "opencode"]),
        prop::sample::select(vec![
            SkillTrigger::User,
            SkillTrigger::Agent,
            SkillTrigger::FileRead,
        ]),
        // Older than the 30-day history up to now, at whole minutes so that
        // uses often share an hour.
        0i64..(33 * 24 * 60),
        prop::option::of(prop::sample::select(vec!["/src/a", "/src/b"])),
        prop::option::of(prop::sample::select(vec!["s1", "s2", "s3"])),
    )
        .prop_map(
            |(skill, harness, trigger, minutes, project, session)| SkillInvocation {
                skill: skill.into(),
                harness: harness.into(),
                trigger,
                at: now() - Duration::minutes(minutes),
                project_path: project.map(Into::into),
                session: session.map(Into::into),
                use_session: None,
            },
        )
}

proptest! {
    #![proptest_config(ProptestConfig::with_cases(256))]

    #[test]
    fn every_split_of_a_skills_uses_adds_up_to_its_30_day_count_in_any_read_order(
        (uses, shuffled) in prop::collection::vec(skill_use(), 0..40)
            .prop_flat_map(|uses| (Just(uses.clone()), Just(uses).prop_shuffle())),
        codex_on in any::<bool>(),
    ) {
        let known_skills: BTreeSet<String> = ["review".into(), "deploy".into()].into();
        let mut sources = DiscoverySources::default();
        sources.set("codex", codex_on);
        let repos = ProjectRepos::default();
        let filter = SkillUseFilter { known_skills: &known_skills, sources: &sources, repos: &repos };
        let stats = skill_stats(&uses, &filter, now());

        for row in &stats {
            let total = row.last_30_days;
            prop_assert!(total > 0, "{} has a row without a use", row.skill);
            prop_assert!(row.last_24_hours <= row.last_7_days);
            prop_assert!(row.last_7_days <= row.last_14_days);
            prop_assert!(row.last_14_days <= total);
            prop_assert_eq!(row.by_day.values().sum::<u32>(), total);
            prop_assert_eq!(row.by_harness_30_days.values().sum::<u32>(), total);
            let triggers = &row.by_trigger_30_days;
            prop_assert_eq!(triggers.user + triggers.agent + triggers.file_read, total);
            prop_assert_eq!(row.by_hour.iter().map(|hour| hour.count).sum::<u32>(), total);
            prop_assert!(row.by_project_30_days.values().sum::<u32>() <= total);
            prop_assert!(codex_on || !row.by_harness_30_days.contains_key("codex"));
        }
        let calendar = skill_heatmap(&uses, &filter, now());
        prop_assert_eq!(
            calendar.days.values().sum::<u32>(),
            stats.iter().map(|row| row.last_30_days).sum::<u32>()
        );
        // A read of the same file in one session at the same minute has no
        // defined winner, so only the counts are compared, not which project.
        let counts = |uses: &[SkillInvocation]| -> Vec<_> {
            skill_stats(uses, &filter, now())
                .into_iter()
                .map(|row| (row.skill, row.last_24_hours, row.last_7_days, row.last_30_days, row.by_day, row.last_used))
                .collect()
        };
        prop_assert_eq!(counts(&uses), counts(&shuffled));
    }
}
