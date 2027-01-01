// Integration test binaries aren't covered by the lib crate's
// `cfg_attr(test, allow(...))`: this file compiles as its own crate, so
// the same allow needs to be declared here too.
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

//! Runs the built `skill-studio` binary with `--json` and checks that
//! nothing lands outside the given home and that a fixture is never written.

use std::path::{Path, PathBuf};

use skill_studio_core::testing::fixtures;

use crate::test_home;

fn complete_folder_tree(root: &Path) -> Vec<(PathBuf, u64, Vec<u8>)> {
    fn walk(root: &Path, path: &Path, entries: &mut Vec<(PathBuf, u64, Vec<u8>)>) {
        let metadata = std::fs::symlink_metadata(path).unwrap();
        let bytes = if metadata.is_symlink() {
            std::fs::read_link(path)
                .unwrap()
                .as_os_str()
                .as_encoded_bytes()
                .to_vec()
        } else if metadata.is_file() {
            std::fs::read(path).unwrap()
        } else {
            Vec::new()
        };
        entries.push((
            path.strip_prefix(root).unwrap().to_path_buf(),
            metadata.len(),
            bytes,
        ));
        if metadata.is_dir() {
            for entry in std::fs::read_dir(path).unwrap() {
                walk(root, &entry.unwrap().path(), entries);
            }
        }
    }
    let mut entries = Vec::new();
    walk(root, root, &mut entries);
    entries.sort();
    entries
}

fn bin() -> PathBuf {
    std::env::var_os("SKILL_STUDIO_TEST_BINARY")
        .map_or_else(|| env!("CARGO_BIN_EXE_skill-studio").into(), PathBuf::from)
}

/// Materializes the named fixture to a fresh temp directory and returns its
/// canonical path.
fn materialized_fixture(name: &str) -> PathBuf {
    let dir = tempfile::tempdir().unwrap().keep();
    let (_, builder) = fixtures::all()
        .into_iter()
        .find(|(n, _)| *n == name)
        .unwrap();
    builder
        .materialize(&dir)
        .unwrap_or_else(|e| panic!("materialize {name}: {e}"));
    dir.canonicalize().unwrap()
}

struct Run {
    status: i32,
    json: serde_json::Value,
}

fn run(args: &[&str]) -> Run {
    run_with_env(args, &[])
}

fn run_with_env(args: &[&str], env: &[(&str, &str)]) -> Run {
    for (key, value) in env {
        if *key == "HOME" {
            test_home::assert_temporary_home(Path::new(value));
        }
    }
    let test_home = test_home::TestHome::default();
    let mut command = test_home.command(bin());
    if let Some(home) = args
        .windows(2)
        .find_map(|pair| matches!(pair[0], "--home" | "--fixture").then_some(Path::new(pair[1])))
    {
        if home.exists() {
            test_home::assert_temporary_home(home);
            command.env("HOME", home);
        }
    }
    let output = command
        .args(args)
        .envs(env.iter().copied())
        .output()
        .expect("run skill-studio");
    let status = output.status.code().expect("no signal");
    let stdout = String::from_utf8(output.stdout).expect("utf8 stdout");
    let json: serde_json::Value = serde_json::from_str(stdout.trim())
        .unwrap_or_else(|e| panic!("stdout is not one JSON document: {e}\n{stdout}"));
    Run { status, json }
}

/// Lists every file under `dir`, relative to it, sorted - `None` when `dir`
/// doesn't exist.
fn snapshot_tree(dir: &Path) -> Option<Vec<PathBuf>> {
    if !dir.exists() {
        return None;
    }
    fn walk(dir: &Path, root: &Path, out: &mut Vec<PathBuf>) {
        for entry in std::fs::read_dir(dir).unwrap() {
            let entry = entry.unwrap();
            let path = entry.path();
            if path.is_dir() {
                walk(&path, root, out);
            } else {
                out.push(path.strip_prefix(root).unwrap().to_path_buf());
            }
        }
    }
    let mut out = Vec::new();
    walk(dir, dir, &mut out);
    out.sort();
    Some(out)
}

/// A universal, skills.sh-owned skill with the unquoted `description: a: b`
/// shape `preview-repair`/`apply-repair` know how to fix - built directly
/// (not through `materialized_fixture`/`--fixture`) because this test needs
/// a `--home` live scope, and a live scope's mutability rule only makes a
/// universal, lock-file-owned skill writable.
fn repairable_live_home() -> PathBuf {
    let home = tempfile::tempdir().unwrap().keep();
    // A per-harness root with no `.skill-lock.json` entry, so the
    // deployment is `Manual`-owned. The core's repair gate
    // (`desktop_repair_apply_modes`) only writes `ApplyFix` for
    // `Manual`/`Copy`/`Fork` owners; a `SkillsSh`-owned universal-canonical
    // skill instead gets `ForkAndFix`/`FixInstalledCopy`, which this core
    // build has no writer for yet, so it would refuse here.
    let dir = home.join(".claude/skills/zeta-bad");
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::write(
        dir.join("SKILL.md"),
        b"---\nname: zeta-bad\ndescription: Use this: when needed\n---\nBody.\n",
    )
    .unwrap();
    home.canonicalize().unwrap()
}

/// The coordinator's hazard fix: `--home <tempdir>` (no `--fixture`) must
/// derive its history and lease roots from that temp directory, never from
/// the real machine's ambient XDG data root - checked end to end through
/// `apply-repair`, the write command that exercises both the lease and the
/// history store.
///
/// Each run's `HOME` is a private empty directory and `XDG_DATA_HOME` is
/// cleared, so its ambient data root sits where only this test can write.
/// The real `~/.local/share/skill-studio` also takes writes from the
/// desktop app and other test runs, which a before/after snapshot of it
/// cannot tell apart from a leak.
#[test]
fn home_flag_writes_nothing_outside_the_given_directory() {
    let ambient_home = tempfile::tempdir().unwrap();
    let ambient_home = ambient_home.path().canonicalize().unwrap();
    let ambient_env = [
        ("HOME", ambient_home.to_str().unwrap()),
        ("XDG_DATA_HOME", ""),
    ];
    let run = |args: &[&str]| run_with_env(args, &ambient_env);

    let home = repairable_live_home();
    // The deployment id is opaque (embeds the percent-encoded home path);
    // read it back from a scan instead of hardcoding it.
    let scan = run(&["scan", "--home", home.to_str().unwrap(), "--json"]);
    let deployment_id = scan.json["data"]["skills"][0]["deployments"][0]["id"]
        .as_str()
        .unwrap()
        .to_string();
    let preview = run(&[
        "preview-repair",
        "--home",
        home.to_str().unwrap(),
        "--deployment-id",
        &deployment_id,
        "--json",
    ]);
    assert_eq!(preview.json["status"], "ok", "{:?}", preview.json);

    let preview_path = home.join("preview.json");
    std::fs::write(
        &preview_path,
        serde_json::to_string(&preview.json["data"]).unwrap(),
    )
    .unwrap();
    let apply = run(&[
        "apply-repair",
        "--home",
        home.to_str().unwrap(),
        "--preview-json",
        preview_path.to_str().unwrap(),
        "--json",
    ]);
    assert_eq!(apply.json["status"], "ok", "{:?}", apply.json);
    let event_id = apply.json["data"]["event_id"].as_str().unwrap().to_string();

    // The event landed under the temp home, not the real data root.
    let history_root = apply.json["scope"]["history_root"].as_str().unwrap();
    assert!(
        Path::new(history_root).starts_with(&home),
        "history_root {history_root} is not under {}",
        home.display()
    );
    let events = run(&[
        "events",
        "--home",
        home.to_str().unwrap(),
        "--json",
        "--detail",
        "full",
    ]);
    assert_eq!(events.status, 0, "{:?}", events.json);
    assert!(events.json["changes"]
        .as_array()
        .unwrap()
        .iter()
        .any(|e| e["id"] == event_id));

    assert_eq!(
        snapshot_tree(&ambient_home),
        Some(Vec::new()),
        "--home run wrote under the ambient home {}",
        ambient_home.display()
    );

    std::fs::remove_dir_all(&home).ok();
}

#[test]
fn fixture_scope_refuses_write_without_tree_changes() {
    let home = materialized_fixture("basic");
    let before = complete_folder_tree(&home);
    let result = run(&[
        "park",
        "gamma",
        "--fixture",
        home.to_str().unwrap(),
        "--json",
    ]);
    assert_eq!(result.status, 2);
    assert_eq!(result.json["errors"][0]["code"], "invalid_scope");
    assert!(result.json["errors"][0]["message"]
        .as_str()
        .unwrap()
        .contains("read-only"));
    assert_eq!(complete_folder_tree(&home), before);
    std::fs::remove_dir_all(home).unwrap();
}
