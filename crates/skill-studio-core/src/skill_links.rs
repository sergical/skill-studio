//! Skill links: lines in one skill's folder that name another skill.
//!
//! `docs/spec-skill-links.md` sections 2.1 and 2.2 define what counts. This
//! module holds no filesystem access; a host adapter hands it the Markdown
//! text of each skill folder.

use std::collections::{BTreeMap, BTreeSet};

use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

/// How much a skill depends on the skill it names. Declared strongest first,
/// so the smaller value wins when one skill names another more than once.
#[derive(
    Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize, JsonSchema,
)]
#[serde(rename_all = "snake_case")]
pub enum LinkStrength {
    /// Reads the other skill's files, or loads it before it starts.
    Needs,
    /// Runs the other skill for a step, or sends the user to it.
    HandsOff,
    /// Names it as related, optional or see-also.
    Mentions,
    /// An index skill lists it as one of its entries.
    Lists,
}

/// The line that made a link.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct LinkEvidence {
    /// File inside the linking skill's folder, with `/` separators.
    pub file: String,
    /// 1-based line number.
    pub line: u32,
    /// The line, trimmed and cut to at most 200 characters.
    pub text: String,
}

/// One skill naming another.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct SkillLink {
    /// The skill whose text names the other.
    pub from: String,
    /// The skill it names.
    pub to: String,
    /// The strongest way any line in `from` names `to`.
    pub strength: LinkStrength,
    /// For a path link, the path as written, relative to `evidence.file`.
    pub path: Option<String>,
    /// The first line with that strength.
    pub evidence: LinkEvidence,
}

/// The Markdown files of one skill folder.
#[derive(Debug, Clone)]
pub struct SkillText {
    /// The skill's name.
    pub name: String,
    /// The skill folder's own name, which a `../<folder>/` path uses.
    pub folder: String,
    /// The pack it came from, when known. The index rule compares a skill
    /// with the rest of its pack.
    pub pack: Option<String>,
    /// `(path inside the folder with / separators, text)` for each `.md` file.
    pub files: Vec<(String, String)>,
}

/// Links found in a set of skills, and which of them are indexes.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct DetectedLinks {
    /// One entry per `(from, to)`, sorted.
    pub links: Vec<SkillLink>,
    /// Marked names in the text that no installation record identifies.
    pub unverified: Vec<SkillLink>,
    /// Skills that list most of their pack, sorted.
    pub indexes: Vec<String>,
}

const EVIDENCE_CHARS: usize = 200;
const INDEX_MIN_TARGETS: usize = 5;
const NEGATIONS: [&str; 8] = [
    "do not call",
    "don't call",
    "never call",
    "do not use",
    "don't use",
    "never use",
    "do not invoke",
    "不要",
];
const OPTIONAL: [&str; 4] = ["if available", "when available", "if installed", "optional"];

struct Found {
    to: String,
    strength: LinkStrength,
    path: Option<String>,
    file: String,
    line: u32,
    text: String,
    list_line: bool,
    unverified: bool,
}

/// Finds every link between the skills in `skills`, and to `other_names`
/// (installed skills or pack listings outside the set), following the rules
/// of `docs/spec-skill-links.md` section 2.
pub fn detect_links(skills: &[SkillText], other_names: &BTreeSet<String>) -> DetectedLinks {
    let vocabulary = LinkVocabulary::new(skills.iter(), other_names);
    let mut result = DetectedLinks::default();
    for skill in skills {
        let mut one = vocabulary.detect(skill);
        result.links.append(&mut one.links);
        result.unverified.append(&mut one.unverified);
        result.indexes.append(&mut one.indexes);
    }
    result
        .links
        .sort_by(|a, b| (&a.from, &a.to).cmp(&(&b.from, &b.to)));
    result
        .unverified
        .sort_by(|a, b| (&a.from, &a.to).cmp(&(&b.from, &b.to)));
    result.indexes.sort();
    result
}

#[derive(Default)]
pub(crate) struct LinkVocabulary<'a> {
    names: BTreeSet<&'a str>,
    /// Names with a character that also ends a word, such as `vercel:deploy`.
    /// Looking up single words cannot find these.
    split_names: Vec<&'a str>,
    by_folder: BTreeMap<&'a str, &'a str>,
    packs: BTreeMap<&'a str, BTreeSet<&'a str>>,
}

impl<'a> LinkVocabulary<'a> {
    pub fn new(
        skills: impl Iterator<Item = &'a SkillText>,
        other_names: &'a BTreeSet<String>,
    ) -> Self {
        let mut names: BTreeSet<_> = other_names.iter().map(String::as_str).collect();
        let mut by_folder = BTreeMap::new();
        let mut packs = BTreeMap::<_, BTreeSet<_>>::new();
        for skill in skills {
            names.insert(skill.name.as_str());
            by_folder.insert(skill.folder.as_str(), skill.name.as_str());
            if let Some(pack) = skill.pack.as_deref() {
                packs.entry(pack).or_default().insert(skill.name.as_str());
            }
        }
        Self {
            split_names: names
                .iter()
                .copied()
                .filter(|name| !name.chars().all(is_word_char))
                .collect(),
            names,
            by_folder,
            packs,
        }
    }

    pub fn detect(&self, skill: &SkillText) -> DetectedLinks {
        let mut rows = Vec::new();
        for (file, text) in &skill.files {
            let mut in_list = false;
            for (index, raw) in instruction_lines(text) {
                let line = raw.trim();
                // An indented line under a list item belongs to that item.
                in_list = is_list_line(line)
                    || (in_list && (line.is_empty() || raw.starts_with([' ', '\t'])));
                let at = LineAt {
                    file,
                    index,
                    list_line: in_list,
                };
                scan_line(self, skill, at, line, &mut rows);
            }
        }
        let index = skill
            .pack
            .as_deref()
            .and_then(|p| self.packs.get(p))
            .is_some_and(|members| is_index(members, &rows));
        let mut best = BTreeMap::new();
        for row in &rows {
            let strength = if !row.unverified
                && index
                && row.list_line
                && row.strength == LinkStrength::Mentions
            {
                LinkStrength::Lists
            } else {
                row.strength
            };
            let entry = best.entry(row.to.as_str()).or_insert((strength, row));
            if (row.unverified, strength) < (entry.1.unverified, entry.0) {
                *entry = (strength, row);
            }
        }
        let (mut links, mut unverified) = (Vec::new(), Vec::new());
        for (strength, row) in best.into_values() {
            let dest = if row.unverified {
                &mut unverified
            } else {
                &mut links
            };
            dest.push(SkillLink {
                from: skill.name.clone(),
                to: row.to.clone(),
                strength,
                path: row.path.clone(),
                evidence: LinkEvidence {
                    file: row.file.clone(),
                    line: row.line,
                    text: row.text.clone(),
                },
            });
        }
        DetectedLinks {
            links,
            unverified,
            indexes: index.then(|| skill.name.clone()).into_iter().collect(),
        }
    }
}
/// An index names at least 5 skills and at least half of its pack, and at
/// least half of the lines that name them are list items or table rows.
fn is_index(members: &BTreeSet<&str>, rows: &[Found]) -> bool {
    let rows: Vec<_> = rows.iter().filter(|r| !r.unverified).collect();
    let targets: BTreeSet<&str> = rows.iter().map(|row| row.to.as_str()).collect();
    let lines: BTreeSet<(&str, u32)> = rows
        .iter()
        .map(|row| (row.file.as_str(), row.line))
        .collect();
    let list_lines: BTreeSet<(&str, u32)> = rows
        .iter()
        .filter(|row| row.list_line)
        .map(|row| (row.file.as_str(), row.line))
        .collect();
    // A skill with no known pack has nothing to be an index of: counting all
    // such skills together would make the answer depend on unrelated installs.
    targets.intersection(members).count() >= INDEX_MIN_TARGETS
        && targets.intersection(members).count() * 2 >= members.len().saturating_sub(1)
        && list_lines.len() * 2 >= lines.len()
}

#[derive(Clone, Copy)]
struct LineAt<'a> {
    file: &'a str,
    index: usize,
    list_line: bool,
}

fn scan_line(
    vocabulary: &LinkVocabulary<'_>,
    skill: &SkillText,
    at: LineAt<'_>,
    line: &str,
    rows: &mut Vec<Found>,
) {
    let LinkVocabulary {
        names,
        split_names,
        by_folder,
        ..
    } = vocabulary;
    if line.is_empty() {
        return;
    }
    let LineAt {
        file,
        index,
        list_line,
    } = at;

    let row = |to: &str, strength: LinkStrength, path: Option<String>| Found {
        to: to.to_string(),
        strength,
        path,
        file: file.to_string(),
        line: u32::try_from(index + 1).unwrap_or(u32::MAX),
        text: cut(line, EVIDENCE_CHARS),
        list_line,
        unverified: false,
    };
    let depth = file.matches('/').count();
    for token in path_tokens(line) {
        let ups = token.split('/').take_while(|part| *part == "..").count();
        let rest = &token[ups * 3..];
        let Some(folder) = rest.split('/').next().filter(|first| !first.is_empty()) else {
            continue;
        };
        // A path that stays inside this folder is internal, including a
        // bundled copy of a sibling (`remotion-best-practices/remotion-studio/`).
        let known = by_folder.contains_key(folder) || names.contains(folder);
        if rest.split('/').any(|part| matches!(part, "" | "." | ".."))
            || ups != depth + 1
            || folder == skill.folder
            || !(known || rest.ends_with("/SKILL.md"))
        {
            continue;
        }
        let to = by_folder.get(folder).copied().unwrap_or(folder);
        if to != skill.name && !negated(line, line.find(token).unwrap_or(0)) {
            let strength = if optional_use(line, line.find(token).unwrap_or(0)) {
                LinkStrength::Mentions
            } else {
                LinkStrength::Needs
            };
            rows.push(row(to, strength, Some(token.to_string())));
        }
    }
    let first_dir = file.split('/').next().unwrap_or("");
    let cleaned = strip_paths(line);
    let lower = cleaned.to_ascii_lowercase();
    for (pos, _) in lower.match_indices("the skill tool ") {
        let before = lower[..pos].trim_end();
        if !matches!(
            before.split_whitespace().next_back(),
            Some("call" | "calls" | "calling")
        ) || negated(&cleaned, pos)
        {
            continue;
        }
        let args = &cleaned[pos + "the skill tool ".len()..];
        let Some(mut args) = args
            .strip_prefix("with ")
            .or_else(|| args.strip_prefix("twice, for "))
        else {
            continue;
        };
        while let Some(quote) = args
            .chars()
            .next()
            .filter(|q| matches!(q, '"' | '`' | '\''))
        {
            let Some((name, rest)) = args[1..].split_once(quote) else {
                break;
            };
            if name != skill.name && is_skill_name(name) {
                let strength = if optional_use(&cleaned, pos) || rest.starts_with(" where possible")
                {
                    LinkStrength::Mentions
                } else {
                    LinkStrength::HandsOff
                };
                rows.push(row(name, strength, None));
            }
            let Some(more) = rest
                .strip_prefix(" and ")
                .or_else(|| rest.strip_prefix(", "))
            else {
                break;
            };
            args = more;
        }
    }
    // A cross-plugin instruction supplies its own source even on a machine
    // where the other plugin has never been installed.
    for (pos, _) in cleaned.match_indices("`/") {
        let Some((name, after)) = cleaned[pos + 2..].split_once('`') else {
            continue;
        };
        if let Some(source) = after
            .strip_prefix(" from the `")
            .and_then(|s| s.split_once("` plugin"))
        {
            if is_skill_name(source.0)
                && is_skill_name(name)
                && name != skill.name
                && !negated(&cleaned, pos)
            {
                rows.push(row(name, LinkStrength::Mentions, None));
            }
        }
    }
    // Preserve an author's literal reference when the last record disappears.
    // The UI can show its line without claiming the token is an installed skill.
    for mark in ["`", "\"", "**"] {
        for literal in cleaned.split(mark).skip(1).step_by(2) {
            let name = match literal.strip_prefix('/') {
                Some(command) => command,
                None if mark == "**" && literal.contains('-') => literal,
                None => continue,
            };
            if !names.contains(name) && is_skill_name(name) && name != skill.name {
                rows.push(Found {
                    unverified: true,
                    ..row(name, LinkStrength::Mentions, None)
                });
            }
        }
    }
    // Look each word up, instead of searching the line for each name: a name
    // counts only as a whole word, and there can be hundreds of names.
    let mut next = 0;
    let words = cleaned
        .split_inclusive(|c: char| !is_word_char(c))
        .map(|part| {
            let start = next;
            next += part.len();
            (start, part.trim_end_matches(|c: char| !is_word_char(c)))
        })
        .filter(|(_, word)| names.contains(word));
    let split = split_names
        .iter()
        .flat_map(|name| cleaned.match_indices(name))
        .filter(|(start, name)| is_boundary(&cleaned, *start, start + name.len()));
    for (start, name) in words.chain(split) {
        if name == skill.name || (file.contains('/') && first_dir == name) {
            continue;
        }
        if mentions(&cleaned, start, start + name.len()) {
            rows.push(row(name, LinkStrength::Mentions, None));
        }
    }
}

// Code samples hold import paths and commands, not instructions.
fn instruction_lines(text: &str) -> impl Iterator<Item = (usize, &str)> {
    let mut fenced = false;
    text.lines().enumerate().filter(move |(_, raw)| {
        let line = raw.trim_start();
        if line.starts_with("```") || line.starts_with("~~~") {
            fenced = !fenced;
            return false;
        }
        !fenced
    })
}

/// An instruction that names a file under a home folder. Keep only the
/// line and, for a shared skill, the name needed for an inventory lookup.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HomePath {
    pub(crate) line: usize,
    pub(crate) shared_skill: Option<String>,
}

/// Only direct instructions in SKILL.md count. Reference pages often
/// document example paths. Never resolve a path supplied by the author.
pub(crate) fn home_paths(text: &str, home: &crate::scope::PhysicalRoot) -> Vec<HomePath> {
    if !["/Users/", "/home/", ":\\", "/.agents/skills/"]
        .iter()
        .any(|prefix| memchr::memmem::find(text.as_bytes(), prefix.as_bytes()).is_some())
    {
        return Vec::new();
    }
    instruction_lines(text)
        .filter_map(|(index, raw)| {
            let path = required_path(raw)?.replace('\\', "/");
            let target = std::path::Path::new(&path);
            let local = target
                .strip_prefix("~")
                .or_else(|_| target.strip_prefix(&home.lexical))
                .or_else(|_| target.strip_prefix(&home.canonical));
            let shared_skill = if let Ok(relative) = local {
                // Only the shared skill directory can be checked from our
                // inventory. Nothing else under this home is judged.
                let name = relative
                    .strip_prefix(crate::identity::UNIVERSAL_ROOT_RELATIVE)
                    .ok()?
                    .to_str()?
                    .strip_suffix("/SKILL.md")?;
                if !is_skill_name(name) {
                    return None;
                }
                Some(name.to_owned())
            } else {
                if !foreign_path(&path) {
                    return None;
                }
                None
            };
            Some(HomePath {
                line: index + 1,
                shared_skill,
            })
        })
        .take(16)
        .collect()
}

fn required_path(raw: &str) -> Option<&str> {
    let line = raw.trim_start_matches(|c: char| {
        c.is_whitespace() || c.is_ascii_digit() || "-.*)".contains(c)
    });
    let (verb, arg) = line
        .trim_start_matches('`')
        .split_once(char::is_whitespace)?;
    let command = verb.eq_ignore_ascii_case("run") || verb.eq_ignore_ascii_case("execute");
    if !command
        && !["read", "open", "load", "source", "cat"]
            .iter()
            .any(|v| verb.eq_ignore_ascii_case(v))
    {
        return None;
    }
    let arg = arg.trim_start();
    let lower = arg.to_ascii_lowercase();
    if OPTIONAL.iter().any(|word| lower.contains(word)) {
        return None;
    }
    let (arg, quoted) = match arg.chars().next()? {
        quote @ ('`' | '"' | '\'') => (arg[1..].split_once(quote)?.0, true),
        _ => (arg.split('`').next()?, false),
    };
    // In "Run `python3 /Users/.../report.py`" the interpreter precedes
    // the path. Only inspect arguments of an explicit command.
    let path = if command {
        arg.split_whitespace()
            .map(|word| {
                word.trim_end_matches(['.', ',', ';'])
                    .trim_matches(['"', '\''])
            })
            .find(|word| {
                word.starts_with("/Users/")
                    || word.starts_with("/home/")
                    || word.starts_with("~/.agents/")
                    || word.as_bytes().get(1) == Some(&b':')
                    || word.contains("/.agents/skills/")
            })?
    } else if quoted {
        arg
    } else {
        arg.split_whitespace()
            .next()?
            .trim_end_matches(['.', ',', ';'])
    };
    (!path.contains(['$', '<', '>', '{', '}', '*', '?'])).then_some(path)
}

fn foreign_path(path: &str) -> bool {
    let rest = if let Some(drive) = path
        .strip_prefix("C:/")
        .or_else(|| path.strip_prefix("c:/"))
    {
        let Some(users) = drive.strip_prefix("Users/") else {
            return !cfg!(windows) && !drive.is_empty();
        };
        users
    } else if let Some(rest) = path
        .strip_prefix("/Users/")
        .or_else(|| path.strip_prefix("/home/"))
    {
        rest
    } else {
        return false;
    };
    let Some((user, file)) = rest.split_once('/') else {
        return false;
    };
    !file.is_empty()
        && !matches!(
            user.to_ascii_lowercase().as_str(),
            "" | "."
                | ".."
                | "..."
                | "user"
                | "username"
                | "name"
                | "alice"
                | "example"
                | "yourname"
                | "me"
                | "you"
        )
}

/// Whether `text` says "skill tool " in any letter case: a fast test that
/// rules out most text before the Skill tool search.
fn names_skill_tool(text: &[u8]) -> bool {
    const PHRASE: &[u8] = b"skill tool ";
    memchr::memchr2_iter(b'k', b'K', text).any(|k| {
        k.checked_sub(1)
            .and_then(|start| text.get(start..start + PHRASE.len()))
            .is_some_and(|found| found.eq_ignore_ascii_case(PHRASE))
    })
}

/// Look only at lines that could require another skill. The inventory has
/// no vocabulary yet, so a path must end in SKILL.md to identify a skill.
/// Keep bounded evidence, never the actual instruction, in the scan cache.
pub(crate) fn strong_refs(folder: &str, file: &str, bytes: &[u8], out: &mut Vec<SkillLink>) {
    const MAX_REFS: usize = 32;
    if out.len() >= MAX_REFS
        || file.len() > EVIDENCE_CHARS
        || (memchr::memmem::find(bytes, b"../").is_none() && !names_skill_tool(bytes))
    {
        return;
    }
    let skill = SkillText {
        name: folder.into(),
        folder: folder.into(),
        pack: None,
        files: Vec::new(),
    };
    let vocabulary = LinkVocabulary::default();
    let mut rows = Vec::new();
    for (index, raw) in instruction_lines(&String::from_utf8_lossy(bytes)) {
        let line = raw.trim();
        if !(line.contains("../") || names_skill_tool(line.as_bytes())) {
            continue;
        }
        scan_line(
            &vocabulary,
            &skill,
            LineAt {
                file,
                index,
                list_line: false,
            },
            line,
            &mut rows,
        );
        for row in rows.drain(..) {
            if !matches!(row.strength, LinkStrength::Needs | LinkStrength::HandsOff)
                || row.to.len() > 64
                || row.path.as_ref().is_some_and(|p| p.len() > EVIDENCE_CHARS)
            {
                continue;
            }
            out.push(SkillLink {
                from: folder.into(),
                to: row.to,
                strength: row.strength,
                path: row.path,
                evidence: LinkEvidence {
                    file: row.file,
                    line: row.line,
                    text: String::new(),
                },
            });
            if out.len() == MAX_REFS {
                return;
            }
        }
    }
}

fn mentions(line: &str, start: usize, end: usize) -> bool {
    let before = &line[..start];
    let after = &line[end..];
    if negated(line, start) || clause(before).contains("called by") || before.ends_with("npx ") {
        return false;
    }
    let after_mark = after.trim_start_matches(['`', '*', '"']);
    if after_mark.starts_with(" cli") || after_mark.starts_with(" command") {
        return false;
    }
    let slash = before.strip_suffix('/').is_some_and(|prefix| {
        prefix
            .chars()
            .next_back()
            .is_none_or(|c| c.is_whitespace() || "`*[(\"'".contains(c))
    }) && !after.starts_with('/');
    slash
        || (before.ends_with('`') && after.starts_with('`'))
        || (before.ends_with("**") && after.starts_with("**"))
        || (before.ends_with('[') && after.starts_with(']'))
        || after_mark.starts_with(" skill")
        || before.ends_with(':')
            && before[..before.len() - 1].ends_with(|c: char| c.is_ascii_alphanumeric())
}

/// The Agent Skills name rule: lowercase letters, digits and single
/// hyphens, 1 to 64 characters, not starting or ending with a hyphen.
fn is_skill_name(s: &str) -> bool {
    (1..=64).contains(&s.len())
        && s.bytes()
            .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-')
        && !s.starts_with('-')
        && !s.ends_with('-')
        && !s.contains("--")
}

fn clause(before: &str) -> &str {
    before.rsplit(['.', ';', '!', '?']).next().unwrap_or(before)
}

fn optional_use(line: &str, start: usize) -> bool {
    let before = clause(&line[..start]).to_ascii_lowercase();
    OPTIONAL.iter().any(|word| before.contains(word))
}

fn negated(line: &str, start: usize) -> bool {
    let before = clause(&line[..start]).to_ascii_lowercase();
    NEGATIONS.iter().any(|word| {
        before
            .trim_end_matches([' ', '`', '*', '/', '"'])
            .ends_with(word)
    }) || before.contains("不要")
}

fn is_boundary(line: &str, start: usize, end: usize) -> bool {
    !line[..start].chars().next_back().is_some_and(is_word_char)
        && !line[end..].chars().next().is_some_and(is_word_char)
}

fn is_word_char(c: char) -> bool {
    c.is_ascii_alphanumeric() || c == '-' || c == '_'
}

fn is_list_line(line: &str) -> bool {
    line.starts_with("- ")
        || line.starts_with("* ")
        || line.starts_with('|')
        || line
            .split_once(". ")
            .is_some_and(|(n, _)| !n.is_empty() && n.chars().all(|c| c.is_ascii_digit()))
}

/// Relative paths that climb out of the file's folder: `../x/SKILL.md`.
fn path_tokens(line: &str) -> Vec<&str> {
    let token_char = |c: char| c.is_ascii_alphanumeric() || "_@.-/".contains(c);
    let mut out = Vec::new();
    let mut search = 0;
    while let Some(found) = line[search..].find("../") {
        let start = search + found;
        let prior = line[..start].chars().next_back();
        if prior.is_some_and(|c| c.is_ascii_alphanumeric() || c == '.' || c == '_') {
            search = start + 3;
            continue;
        }
        let end = line[start..]
            .char_indices()
            .find(|(_, c)| !token_char(*c))
            .map_or(line.len(), |(offset, _)| start + offset);
        // A path that ends a sentence keeps its period out of the file name.
        let token = line[start..end].trim_end_matches(['.', ',', ':', ';']);
        out.push(token);
        search = end.max(start + 3);
    }
    out
}

/// The line with link targets and relative paths blanked, so names inside a
/// path are judged as the path, not again as names.
fn strip_paths(line: &str) -> String {
    let mut out = line.to_string();
    for token in path_tokens(line) {
        out = out.replacen(token, &" ".repeat(token.len()), 1);
    }
    out
}

fn cut(s: &str, chars: usize) -> String {
    s.chars().take(chars).collect()
}
