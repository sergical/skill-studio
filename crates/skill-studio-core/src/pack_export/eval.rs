//! Offline export of one skill and Markdown cases in Claude Code's plugin layout.
//! <https://code.claude.com/docs/en/plugin-evals#eval-suite-reference>

use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};

use super::{
    open_dir, refuse, PackFolder, PlannedFile, MAX_FILES, MAX_FILE_BYTES, MAX_TOTAL_BYTES,
};
use crate::error::CoreError;
use crate::frontmatter::{is_valid_skill_name, parse_frontmatter};
use crate::ports::{DirHandle, FileKind, ScopeFs};
use crate::yaml;

/// Prepare an independent plugin in a new directory. Returns the case names.
/// Read and validate all inputs before creating anything. Write the manifest last.
pub fn prepare(
    fs: &dyn ScopeFs,
    skill: &Path,
    cases: Option<&Path>,
    resources: &[String],
    destination: &Path,
) -> Result<Vec<String>, CoreError> {
    // A managed install may itself be a link. Its real directory is the boundary.
    let skill = fs
        .canonicalize(skill)
        .map_err(|e| CoreError::io(skill, e))?;
    let source = open_dir(fs, &skill)?;
    let default = skill.join("evals");
    let cases = cases.unwrap_or(&default);
    let suite = plain_dir(fs, cases).map_err(|e| {
        e.with_detail("Give --cases a folder of Markdown cases or add evals/ to the skill")
    })?;
    let (Some(parent), Some(name)) = (
        destination.parent(),
        destination.file_name().and_then(|s| s.to_str()),
    ) else {
        return Err(refuse(
            destination,
            "choose a new folder with an existing parent",
        ));
    };
    let parent = if parent.as_os_str().is_empty() {
        Path::new(".")
    } else {
        parent
    };
    let target = plain_dir(fs, parent)?;
    let resolved = |p: &Path| fs.canonicalize(p).map_err(|e| CoreError::io(p, e));
    let real_parent = resolved(parent)?;
    if real_parent.starts_with(&skill) || real_parent.starts_with(resolved(cases)?) {
        return Err(refuse(
            destination,
            "choose a folder outside the skill and its cases",
        ));
    }

    let mut plan = Plan::default();
    plan.skill(&*source, resources)?;
    let names = plan.cases(&*suite)?;
    plan.files.push(PlannedFile {
        relative: ".claude-plugin/plugin.json".into(),
        bytes: br#"{"name":"skill-comparison"}"#.to_vec(),
        mode: 0o600,
    });
    let folder = target.create_dir(name).map_err(|e| {
        if e.kind() == std::io::ErrorKind::AlreadyExists {
            refuse(
                destination,
                "destination already exists, choose a new folder",
            )
        } else {
            CoreError::io(destination, e)
        }
    })?;
    PackFolder {
        folder,
        created: true,
    }
    .write(destination, &plan.files)?;
    Ok(names)
}

fn plain_dir(fs: &dyn ScopeFs, path: &Path) -> Result<Box<dyn DirHandle>, CoreError> {
    let absolute = std::path::absolute(path).map_err(|e| CoreError::io(path, e))?;
    // macOS exposes its system temporary folders through these aliases.
    #[cfg(target_os = "macos")]
    let absolute = if absolute.starts_with("/var") || absolute.starts_with("/tmp") {
        Path::new("/private").join(absolute.strip_prefix("/").unwrap_or(&absolute))
    } else {
        absolute
    };
    fs.fsops_open_dir(&absolute)
        .map_err(|e| CoreError::io(path, e))?
        .ok_or_else(|| refuse(path, "cannot open this folder safely"))
}

#[derive(Default)]
struct Plan {
    files: Vec<PlannedFile>,
    total: u64,
}

impl Plan {
    fn add(&mut self, relative: PathBuf, (bytes, mode): (Vec<u8>, u32)) -> Result<(), CoreError> {
        self.total += bytes.len() as u64;
        if self.total > MAX_TOTAL_BYTES || self.files.len() >= MAX_FILES {
            return Err(refuse(
                &relative,
                "too many files or bytes for a local comparison",
            ));
        }
        self.files.push(PlannedFile {
            relative,
            bytes,
            mode: 0o600 | (mode & 0o100),
        });
        Ok(())
    }

    fn skill(&mut self, source: &dyn DirHandle, resources: &[String]) -> Result<(), CoreError> {
        let path = Path::new("SKILL.md");
        let file = source
            .read_file("SKILL.md", MAX_FILE_BYTES)
            .map_err(|e| CoreError::io(path, e))?;
        let text = std::str::from_utf8(&file.0).map_err(|_| refuse(path, "expected UTF-8"))?;
        let parsed = parse_frontmatter(text);
        let name = parsed
            .as_frontmatter()
            .and_then(|f| f.name.as_deref())
            .filter(|s| is_valid_skill_name(s))
            .ok_or_else(|| refuse(path, "give the skill a valid name in its frontmatter"))?;
        let into = Path::new("skills").join(name);
        // Only literal resource paths and explicitly requested dependencies.
        // Never copy the whole installation, even for a managed skill.
        let mut paths: BTreeSet<_> = resources.iter().map(String::as_str).collect();
        for word in text.split(|c: char| c.is_whitespace() || "`'\"()[]<>".contains(c)) {
            let word = word
                .trim_start_matches("./")
                .trim_end_matches([',', '.', ':', ';']);
            if resource_path(word) && Path::new(word).extension().is_some() {
                paths.insert(word);
            }
        }
        for resource in paths {
            let path = Path::new(resource);
            let Some((folder, rest)) = resource.split_once('/').filter(|_| {
                resource_path(resource) && resource.split('/').all(allowed_resource_part)
            }) else {
                return Err(refuse(
                    path,
                    "use a plain file under scripts/, references/ or assets/",
                ));
            };
            let io = |e| CoreError::io(path, e);
            let mut dir = source.open_dir(folder).map_err(io)?;
            let mut parts = rest.split('/');
            let leaf = parts.next_back().unwrap_or_default();
            for part in parts {
                dir = dir.open_dir(part).map_err(io)?;
            }
            self.add(
                into.join(path),
                dir.read_file(leaf, MAX_FILE_BYTES).map_err(io)?,
            )?;
        }
        self.add(into.join(path), file)
    }

    fn cases(&mut self, suite: &dyn DirHandle) -> Result<Vec<String>, CoreError> {
        let root = Path::new("evals");
        let mut names = Vec::new();
        for entry in suite.entries().map_err(|e| CoreError::io(root, e))? {
            let name = entry.name;
            if name.starts_with('.')
                || name.eq_ignore_ascii_case("results")
                || entry.kind == FileKind::File
            {
                continue;
            }
            let path = root.join(&name);
            let io = |e| CoreError::io(&path, e);
            let case = suite.open_dir(&name).map_err(io)?;
            if name.contains(char::is_control)
                || name == "mocks"
                || case
                    .entries()
                    .map_err(io)?
                    .iter()
                    .any(|e| matches!(e.name.as_str(), "case.yaml" | "mocks"))
            {
                return Err(refuse(
                    &path,
                    "only Markdown cases without mocks are supported",
                ));
            }
            self.markdown(&*case, &path, "prompt.md", false)?;
            let graders = case.open_dir("graders").map_err(io)?;
            let before = self.files.len();
            for grader in graders.entries().map_err(io)? {
                if !grader.name.starts_with('.')
                    && Path::new(&grader.name)
                        .extension()
                        .is_some_and(|ext| ext == "md")
                {
                    self.markdown(&*graders, &path.join("graders"), &grader.name, true)?;
                }
            }
            if self.files.len() == before {
                return Err(refuse(
                    &path,
                    "add at least one Markdown grader under graders/",
                ));
            }
            names.push(name);
        }
        if names.is_empty() {
            return Err(refuse(
                root,
                "add a case folder with prompt.md and graders/*.md",
            ));
        }
        names.sort();
        Ok(names)
    }

    fn markdown(
        &mut self,
        dir: &dyn DirHandle,
        parent: &Path,
        name: &str,
        grader: bool,
    ) -> Result<(), CoreError> {
        let path = parent.join(name);
        let file = dir
            .read_file(name, MAX_FILE_BYTES)
            .map_err(|e| CoreError::io(&path, e))?;
        let bad = || {
            refuse(
                &path,
                "expected a Markdown prompt or a grader with a supported type",
            )
        };
        let text = std::str::from_utf8(&file.0)
            .map_err(|_| bad())?
            .replace("\r\n", "\n");
        let (header, body) = if let Some(rest) = text.strip_prefix("---\n") {
            let (yaml, body) = rest
                .split_once("\n---")
                .filter(|(_, tail)| tail.is_empty() || tail.starts_with('\n'))
                .ok_or_else(bad)?;
            (
                yaml::from_str::<BTreeMap<String, yaml::Value>>(yaml).map_err(|_| bad())?,
                body.trim(),
            )
        } else {
            (BTreeMap::new(), text.trim())
        };
        if grader {
            let Some(yaml::Value::String(kind)) = header.get("type") else {
                return Err(bad());
            };
            if !matches!(
                kind.as_str(),
                "regex" | "llm" | "tool_used" | "tool_order" | "file_exists" | "baseline"
            ) {
                return Err(bad());
            }
        } else if body.is_empty() {
            return Err(refuse(&path, "write a prompt after the frontmatter"));
        } else if ["name", "runs", "model", "plugins", "env"]
            .iter()
            .any(|key| header.contains_key(*key))
        {
            return Err(refuse(
                &path,
                "omit name, runs, model, plugins and env overrides from the prompt",
            ));
        }
        self.add(path, file)
    }
}

fn resource_path(path: &str) -> bool {
    ["scripts/", "references/", "assets/"]
        .iter()
        .any(|prefix| path.starts_with(prefix))
}

fn allowed_resource_part(name: &str) -> bool {
    let lower = name.to_ascii_lowercase();
    !name.is_empty()
        && !name.starts_with('.')
        && !name.contains(char::is_control)
        && !matches!(lower.as_str(), "results" | "id_rsa" | "id_ed25519")
        && ![
            "credential",
            "secret",
            "token",
            "password",
            ".pem",
            ".key",
            ".p12",
        ]
        .iter()
        .any(|s| lower.contains(s))
}
