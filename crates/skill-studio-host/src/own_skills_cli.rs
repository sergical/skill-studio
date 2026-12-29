//! Skill Studio's own copy of the pinned skills CLI. Starting the CLI through
//! `npx` costs about half a second per call; the core runs this copy with
//! `node` instead when it is there (`skills_cli_agents::own_skills_cli_dir`).
//!
//! The desktop app and the MCP server call [`keep_own_skills_cli`] once, in
//! the background after they start. Nothing here is reported to the user:
//! without a copy every call goes through `npx`.

use std::path::{Path, PathBuf};
use std::time::Duration;

use skill_studio_core::ports::{
    NeverCancel, ProcessOutput, ProcessSpawner, ProcessSpec, ToolLookup,
};
use skill_studio_core::skills_cli_agents::{
    own_skills_cli_dir, SKILLS_CLI_ENTRY, SKILLS_CLI_MIN_NODE, SKILLS_CLI_PACKAGE,
};

/// The pinned package and the exact versions and hashes of what it needs, for `npm ci`.
const MANIFEST: &str = include_str!("../skills-cli/package.json");
const LOCKFILE: &str = include_str!("../skills-cli/package-lock.json");

/// A folder being built or removed. One this old was left by a process that stopped.
const UNFINISHED_PREFIX: &str = ".unfinished-";
const UNFINISHED_MAX_AGE: Duration = Duration::from_hours(24);

/// Every start of a Skill Studio that pins a version renews that version's
/// folder, so another version's folder this old belongs to one no longer used.
const OTHER_VERSION_MAX_AGE: Duration = Duration::from_hours(30 * 24);

/// True when `args` start the skills CLI from Skill Studio's own copy.
pub(crate) fn is_own_skills_cli(args: &[String]) -> bool {
    args.first().is_some_and(|entry| {
        Path::new(entry).ends_with(own_skills_cli_dir(Path::new("")).join(SKILLS_CLI_ENTRY))
    })
}

/// Installs the pinned skills CLI under `data_root` unless a working copy is
/// there, and removes copies no longer used. Blocks while npm downloads.
///
/// Does nothing for a fixture or an explicit home, and with
/// `SKILL_STUDIO_AUTO_UPDATE=0`, which turns off background downloads.
pub fn keep_own_skills_cli(data_root: &Path, tools: &dyn ToolLookup, spawner: &dyn ProcessSpawner) {
    let set = |name| std::env::var_os(name).is_some();
    if set("SKILL_STUDIO_FIXTURE")
        || set("SKILL_STUDIO_HOME")
        || std::env::var("SKILL_STUDIO_AUTO_UPDATE").as_deref() == Ok("0")
    {
        return;
    }
    let _ = install(data_root, tools, spawner);
}

fn install(data_root: &Path, tools: &dyn ToolLookup, spawner: &dyn ProcessSpawner) -> Option<()> {
    let copy = own_skills_cli_dir(data_root);
    let folder = copy.parent()?;
    let node = tools.find_binary("node")?;
    std::fs::create_dir_all(folder).ok()?;
    // The CLI cannot start on an older Node, so a copy could be neither built
    // nor checked: leave what is there for when a newer Node is back.
    let version = run(spawner, &node, folder, vec!["--version".to_string()])?;
    if node_version(&version.stdout)? < SKILLS_CLI_MIN_NODE {
        return None;
    }
    remove_unused(folder, &copy);
    if copy.exists() {
        // A failed start of `node` says nothing about the copy.
        let checked = run(spawner, &node, &copy, version_args(&copy))?;
        if is_pinned(&copy, &checked) {
            std::fs::File::open(&copy)
                .and_then(|dir| dir.set_modified(std::time::SystemTime::now()))
                .ok()?;
            return Some(());
        }
        discard(folder, &copy);
    }
    // npm must belong to the `npx` it replaces: a test or a wrapper that puts
    // its own `npx` first on PATH must not get the real package.
    let npm = tools.find_binary("npm")?;
    if npm.parent() != tools.find_binary("npx")?.parent() {
        return None;
    }
    let staging = unfinished(folder);
    std::fs::create_dir(&staging).ok()?;
    std::fs::write(staging.join("package.json"), MANIFEST).ok()?;
    std::fs::write(staging.join("package-lock.json"), LOCKFILE).ok()?;
    let args = [
        "ci",
        // Not the full path: npm refuses the lockfile when that goes through a link.
        "--prefix",
        ".",
        "--ignore-scripts",
        "--no-audit",
        "--no-fund",
        "--fetch-retries=0",
    ];
    let ready = run(spawner, &npm, &staging, args.map(String::from).to_vec())
        .filter(|output| output.status == Some(0))
        .and_then(|_| run(spawner, &node, &staging, version_args(&staging)))
        .is_some_and(|output| is_pinned(&staging, &output));
    // The rename fails when another process finished first; its copy stays.
    if !ready || std::fs::rename(&staging, &copy).is_err() {
        std::fs::remove_dir_all(&staging).ok()?;
    }
    Some(())
}

fn run(
    spawner: &dyn ProcessSpawner,
    program: &Path,
    cwd: &Path,
    args: Vec<String>,
) -> Option<ProcessOutput> {
    let spec = ProcessSpec {
        program: program.to_str()?.to_string(),
        args,
        cwd: Some(cwd.to_path_buf()),
        env: Vec::new(),
        timeout_ms: 120_000,
    };
    let output = spawner.run(&spec, &NeverCancel).ok()?;
    (!output.timed_out).then_some(output)
}

/// (major, minor) from `node --version`, such as `v22.20.0`.
fn node_version(output: &str) -> Option<(u32, u32)> {
    let mut parts = output.trim().trim_start_matches('v').split('.');
    Some((parts.next()?.parse().ok()?, parts.next()?.parse().ok()?))
}

fn version_args(copy: &Path) -> Vec<String> {
    vec![
        copy.join(SKILLS_CLI_ENTRY).display().to_string(),
        "--version".to_string(),
    ]
}

/// Whether `copy` holds the pinned package and its CLI answered with the pinned version.
fn is_pinned(copy: &Path, version_output: &ProcessOutput) -> bool {
    let manifest = std::fs::read(copy.join("node_modules/skills/package.json"))
        .ok()
        .and_then(|bytes| serde_json::from_slice::<serde_json::Value>(&bytes).ok())
        .unwrap_or_default();
    let version = version_output.stdout.trim();
    version_output.status == Some(0)
        && manifest["version"] == version
        && format!(
            "{}@{version}",
            manifest["name"].as_str().unwrap_or_default()
        ) == SKILLS_CLI_PACKAGE
}

fn unfinished(folder: &Path) -> PathBuf {
    folder.join(format!("{UNFINISHED_PREFIX}{}", ulid::Ulid::generate()))
}

/// Takes `copy` out of use in one step, then deletes it.
fn discard(folder: &Path, copy: &Path) {
    let gone = unfinished(folder);
    if std::fs::rename(copy, &gone).is_ok() {
        let _ = std::fs::remove_dir_all(gone);
    }
}

fn remove_unused(folder: &Path, current: &Path) {
    let Ok(entries) = std::fs::read_dir(folder) else {
        return;
    };
    for entry in entries.flatten() {
        let name = entry.file_name();
        let max_age = if name.to_string_lossy().starts_with(UNFINISHED_PREFIX) {
            UNFINISHED_MAX_AGE
        } else {
            OTHER_VERSION_MAX_AGE
        };
        let old = entry
            .metadata()
            .and_then(|facts| facts.modified())
            .is_ok_and(|changed| changed.elapsed().is_ok_and(|age| age > max_age));
        if old && entry.path() != current {
            discard(folder, &entry.path());
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn lockfile_installs_the_pinned_skills_cli_or_a_version_bump_leaves_it_behind() {
        let manifest: serde_json::Value = serde_json::from_str(MANIFEST).unwrap();
        let lockfile: serde_json::Value = serde_json::from_str(LOCKFILE).unwrap();
        let (name, version) = SKILLS_CLI_PACKAGE.split_once('@').unwrap();
        let (major, minor) = SKILLS_CLI_MIN_NODE;
        let packages = &lockfile["packages"];
        let locked = &packages[format!("node_modules/{name}")];
        assert_eq!(manifest["dependencies"][name], version);
        assert_eq!(packages[""]["dependencies"], manifest["dependencies"]);
        assert_eq!(locked["version"], version);
        assert_eq!(locked["engines"]["node"], format!(">={major}.{minor}.0"));
    }
}
