//! Offline export of one skill and Markdown cases in Claude Code's plugin layout.
//! <https://code.claude.com/docs/en/plugin-evals#eval-suite-reference>

pub mod scores;

use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};

use super::{
    open_dir, refuse, PackFolder, PlannedFile, MAX_FILES, MAX_FILE_BYTES, MAX_TOTAL_BYTES,
};
use crate::error::CoreError;
use crate::frontmatter::{is_valid_skill_name, parse_frontmatter};
use crate::ports::{DirHandle, FileKind, ScopeFs};
use crate::skill_evals::{skill_md_digest, CaseScore, SavedScore};
use crate::yaml;

/// Holds the digest of the SKILL.md a comparison was prepared with.
const PREPARED_DIGEST: &str = "skill-md.sha256";

/// What was included in the local plugin and what the author should check.
#[derive(Default)]
pub struct Preparation {
    /// The skill's name from its frontmatter.
    pub skill: String,
    /// Markdown case folders.
    pub cases: Vec<String>,
    /// Additional files copied relative to the skill.
    pub resources: Vec<String>,
    /// References found in the skill that could not be copied.
    pub unresolved: Vec<String>,
}

/// Prepare an independent plugin in a new directory.
/// Read and validate all inputs before creating anything. Write the manifest last.
pub fn prepare(
    fs: &dyn ScopeFs,
    skill: &Path,
    cases: Option<&Path>,
    resources: &[String],
    destination: &Path,
) -> Result<Preparation, CoreError> {
    // A managed install may itself be a link. Its real directory is the boundary.
    let skill = fs
        .canonicalize(skill)
        .map_err(|e| CoreError::io(skill, e))?;
    let source = open_dir(fs, &skill)?;
    let default = skill.join("evals");
    let cases = cases.unwrap_or(&default);
    let (case_root, suite) = plain_dir(fs, cases).map_err(|e| {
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
    let (real_parent, target) = plain_dir(fs, parent)?;
    if real_parent.starts_with(&skill) || real_parent.starts_with(case_root) {
        return Err(refuse(
            destination,
            "choose a folder outside the skill and its cases",
        ));
    }

    let mut plan = Plan::default();
    plan.skill(&*source, resources)?;
    plan.report.cases = plan.cases(&*suite)?;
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
    Ok(plan.report)
}

/// Results found in a prepared plugin folder.
pub struct Finished {
    /// The skill that was compared.
    pub skill: String,
    /// Complete comparisons, ready to save.
    pub scores: Vec<SavedScore>,
    /// Result folders left out, each with the reason.
    pub left_out: Vec<(String, &'static str)>,
}

/// Read the results `claude plugin eval` wrote into a folder [`prepare`] made.
pub fn finished(fs: &dyn ScopeFs, comparison: &Path) -> Result<Finished, CoreError> {
    let (root, folder) = plain_dir(fs, comparison)?;
    let unprepared = || refuse(comparison, "give a folder made with eval --prepare");
    let skills = folder.open_dir("skills").map_err(|_| unprepared())?;
    let entries = skills.entries().map_err(|e| CoreError::io(&root, e))?;
    let [entry] = entries.as_slice() else {
        return Err(unprepared());
    };
    let skill = entry.name.clone();
    if !is_valid_skill_name(&skill) {
        return Err(unprepared());
    }
    let (text, _) = skills
        .open_dir(&skill)
        .and_then(|dir| dir.read_file("SKILL.md", MAX_FILE_BYTES))
        .map_err(|_| unprepared())?;
    let digest = skill_md_digest(&text);
    let (prepared, _) = folder
        .read_file(PREPARED_DIGEST, MAX_FILE_BYTES)
        .map_err(|_| unprepared())?;
    if prepared != digest.as_bytes() {
        return Err(refuse(
            &comparison.join("skills").join(&skill).join("SKILL.md"),
            "changed after this comparison was prepared, so its scores may be for another text. Prepare a new one",
        ));
    }
    let results = root.join("evals/results");
    let mut folders: Vec<String> = match folder
        .open_dir("evals")
        .and_then(|evals| evals.open_dir("results"))
        .and_then(|dir| dir.entries())
    {
        Ok(entries) => entries
            .into_iter()
            .filter(|entry| entry.kind == FileKind::Dir)
            .map(|entry| entry.name)
            .collect(),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Vec::new(),
        Err(e) => return Err(CoreError::io(&results, e)),
    };
    if folders.is_empty() {
        return Err(refuse(
            comparison,
            "no results yet, run the commands eval --prepare printed first",
        ));
    }
    folders.sort();
    let mut found = Finished {
        skill,
        scores: Vec::new(),
        left_out: Vec::new(),
    };
    for name in folders {
        match scores::read(fs, &results.join(&name).join("aggregate-result.json")) {
            Ok(summary) => match complete(summary, &digest) {
                Ok(score) => found.scores.push(score),
                Err(reason) => found.left_out.push((name, reason)),
            },
            Err(_) => found.left_out.push((name, "no readable result")),
        }
    }
    Ok(found)
}

/// Only a comparison with both scores for every case is worth keeping.
fn complete(summary: scores::Summary, digest: &str) -> Result<SavedScore, &'static str> {
    if summary.partial {
        return Err("partial report");
    }
    let run = summary.run;
    let cases = summary
        .cases
        .iter()
        .map(|case| {
            let reason = case.warnings.first().copied();
            case.with_skill
                .zip(case.without_skill)
                .map(|(with_skill, without_skill)| CaseScore {
                    with_skill,
                    without_skill,
                })
                .ok_or(reason.unwrap_or("missing score"))
        })
        .collect::<Result<_, _>>()?;
    Ok(SavedScore {
        model: run.model.ok_or("no model name in the result")?,
        judge_model: run.judge_model,
        ran_at: run.started_at.ok_or("no start time in the result")?,
        skill_md_sha256: digest.to_owned(),
        runs: run.runs,
        estimated_cost_usd: summary.estimated_cost_usd,
        cases,
    })
}

fn plain_dir(fs: &dyn ScopeFs, path: &Path) -> Result<(PathBuf, Box<dyn DirHandle>), CoreError> {
    let absolute = std::path::absolute(path).map_err(|e| CoreError::io(path, e))?;
    // macOS exposes its system temporary folders through these aliases.
    #[cfg(target_os = "macos")]
    let absolute = if absolute.starts_with("/var") || absolute.starts_with("/tmp") {
        Path::new("/private").join(absolute.strip_prefix("/").unwrap_or(&absolute))
    } else {
        absolute
    };
    // Check the prefix before each .. so link/.. cannot hide a redirect.
    let mut plain = PathBuf::new();
    for part in absolute.components() {
        if part == std::path::Component::ParentDir {
            open_dir(fs, &plain)?;
            plain.pop();
        } else {
            plain.push(part);
        }
    }
    let dir = open_dir(fs, &plain)?;
    let real = fs
        .canonicalize(&plain)
        .map_err(|e| CoreError::io(path, e))?;
    Ok((real, dir))
}

#[derive(Default)]
struct Plan {
    report: Preparation,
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
        name.clone_into(&mut self.report.skill);
        let digest = skill_md_digest(&file.0).into_bytes();
        self.add(PREPARED_DIGEST.into(), (digest, 0o600))?;
        let into = Path::new("skills").join(name);
        let mut paths = references(text);
        paths.extend(resources.iter().map(String::as_str));
        for resource in paths {
            let explicit = resources.iter().any(|r| r == resource);
            let path = Path::new(resource);
            if !allowed_resource(resource) {
                if explicit {
                    return Err(refuse(
                        path,
                        "refusing a private, unsafe or unsupported resource path",
                    ));
                }
                self.report.unresolved.push(resource.to_owned());
                continue;
            }
            match read_resource(source, resource) {
                Ok(file) => {
                    self.add(into.join(path), file)?;
                    self.report.resources.push(resource.to_owned());
                }
                Err(e)
                    if !explicit
                        && matches!(
                            e.kind(),
                            std::io::ErrorKind::NotFound | std::io::ErrorKind::IsADirectory
                        ) =>
                {
                    self.report.unresolved.push(resource.to_owned());
                }
                Err(e) => return Err(CoreError::io(path, e)),
            }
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
            if kind == "baseline" {
                return Err(refuse(
                    &path,
                    "baseline graders need a transcript, which preparation does not copy",
                ));
            }
            if !matches!(
                kind.as_str(),
                "regex" | "llm" | "tool_used" | "tool_order" | "file_exists"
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

// Read literal paths only. Examples and globs may name files that do not exist.
fn references(text: &str) -> BTreeSet<&str> {
    let mut paths = BTreeSet::new();
    for word in text.split(|c: char| c.is_whitespace() || "`'\"()[]<>".contains(c)) {
        let prefixed = word.strip_prefix("${CLAUDE_SKILL_DIR}/");
        let word = prefixed
            .unwrap_or(word)
            .trim_start_matches("./")
            .split('#')
            .next()
            .unwrap_or_default()
            .trim_end_matches([',', '.', ':', ';']);
        if (prefixed.is_some() || standard_folder(word)) && !word.is_empty() {
            paths.insert(word);
        }
    }
    for link in text.split("](").skip(1).filter_map(|s| s.split_once(')')) {
        let path = link
            .0
            .split('#')
            .next()
            .unwrap_or_default()
            .trim_start_matches("${CLAUDE_SKILL_DIR}/")
            .trim_start_matches("./");
        if !path.is_empty() && !path.contains(':') && !path.starts_with('/') {
            paths.insert(path);
        }
    }
    paths
}

fn standard_folder(path: &str) -> bool {
    ["scripts/", "references/", "assets/"]
        .iter()
        .any(|prefix| path.starts_with(prefix))
}

fn allowed_resource(path: &str) -> bool {
    let extension = Path::new(path)
        .extension()
        .and_then(|ext| ext.to_str())
        .unwrap_or_default()
        .to_ascii_lowercase();
    let source_file = matches!(
        extension.as_str(),
        "md" | "sh" | "py" | "js" | "ts" | "mjs" | "rb" | "css" | "scss" | "tsx" | "jsx"
    );
    (!path.contains('/') || standard_folder(path))
        && path.split('/').all(|name| {
            let lower = name.to_ascii_lowercase();
            let stem = lower.split('.').next().unwrap_or_default();
            !name.is_empty()
                && !name.starts_with('.')
                && !name.contains(char::is_control)
                && !matches!(
                    lower.as_str(),
                    "skill.md"
                        | "results"
                        | "evals"
                        | "aggregate-result.json"
                        | "result.json"
                        | "report.html"
                )
                && !matches!(stem, "id_rsa" | "id_ed25519" | "api-key" | "api_key")
                && (source_file || !matches!(stem, "auth" | "env" | "tokens"))
                && !stem.split(['-', '_']).any(|part| {
                    matches!(
                        part,
                        "credential" | "credentials" | "secret" | "secrets" | "token" | "password"
                    )
                })
                && !matches!(
                    lower.rsplit('.').next(),
                    Some("pem" | "key" | "p12" | "pfx")
                )
        })
}

fn read_resource(source: &dyn DirHandle, path: &str) -> std::io::Result<(Vec<u8>, u32)> {
    let read = |dir: &dyn DirHandle, name: &str| {
        if dir.kind(name)? == FileKind::Dir {
            return Err(std::io::ErrorKind::IsADirectory.into());
        }
        dir.read_file(name, MAX_FILE_BYTES)
    };
    let Some((folder, rest)) = path.split_once('/') else {
        return read(source, path);
    };
    let mut dir = source.open_dir(folder)?;
    let mut parts = rest.split('/');
    let leaf = parts.next_back().unwrap_or_default();
    for part in parts {
        dir = dir.open_dir(part)?;
    }
    read(&*dir, leaf)
}
