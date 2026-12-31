// Integration test crate: `unwrap` and `expect` are the assertions here.
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

//! Skill link detection on real packs: the links a person read line by line
//! in `docs/research/skill-links-evidence.md`, checked against the pinned
//! copies in `tests/fixtures/real-packs` (refresh with
//! `tools/refresh-real-packs.sh`).

use std::collections::BTreeSet;
use std::fs;
use std::path::{Path, PathBuf};

use proptest::prelude::*;
use skill_studio_core::frontmatter::frontmatter_fields;
use skill_studio_core::skill_links::{detect_links, SkillText};

fn packs_root() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/real-packs")
}

fn markdown_files(dir: &Path, root: &Path, out: &mut Vec<(String, String)>) {
    let mut entries: Vec<_> = fs::read_dir(dir)
        .unwrap()
        .map(|e| e.unwrap().path())
        .collect();
    entries.sort();
    for path in entries {
        if path.is_dir() {
            markdown_files(&path, root, out);
        } else if path.extension().is_some_and(|ext| ext == "md") {
            let rel = path
                .strip_prefix(root)
                .unwrap()
                .to_string_lossy()
                .replace('\\', "/");
            out.push((rel, fs::read_to_string(&path).unwrap()));
        }
    }
}

fn skill_dirs(dir: &Path, out: &mut Vec<PathBuf>) {
    if dir.join("SKILL.md").is_file() {
        out.push(dir.to_path_buf());
        return;
    }
    let mut entries: Vec<_> = fs::read_dir(dir)
        .unwrap()
        .map(|e| e.unwrap().path())
        .collect();
    entries.sort();
    for path in entries.into_iter().filter(|p| p.is_dir()) {
        skill_dirs(&path, out);
    }
}

fn pack(folder: &str) -> Vec<SkillText> {
    let mut dirs = Vec::new();
    skill_dirs(&packs_root().join(folder).join("skills"), &mut dirs);
    dirs.into_iter()
        .map(|dir| {
            let mut files = Vec::new();
            markdown_files(&dir, &dir, &mut files);
            let skill_md = fs::read_to_string(dir.join("SKILL.md")).unwrap();
            let folder_name = dir.file_name().unwrap().to_string_lossy().to_string();
            let name = frontmatter_fields(&skill_md)
                .get("name")
                .cloned()
                .unwrap_or(folder_name.clone());
            SkillText {
                name,
                folder: folder_name,
                pack: Some(folder.to_string()),
                files,
            }
        })
        .collect()
}

proptest! {
    #![proptest_config(ProptestConfig::with_cases(16))]
    /// Links do not depend on the order the scan hands the skills over.
    #[test]
    fn links_are_the_same_whatever_order_the_skills_come_in(
        order in Just((0..pack("mattpocock_skills").len()).collect::<Vec<_>>()).prop_shuffle()
    ) {
        let skills = pack("mattpocock_skills");
        let shuffled: Vec<SkillText> = order.iter().map(|&i| skills[i].clone()).collect();
        prop_assert_eq!(detect_links(&shuffled, &BTreeSet::new()), detect_links(&skills, &BTreeSet::new()));
    }
}
