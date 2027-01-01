//! Codex transcript parsing: `~/.codex/sessions/**/*.jsonl` and
//! `~/.codex/archived_sessions/**/*.jsonl`. Unlike Claude Code, a Codex line
//! doesn't repeat its session id or project path - those are stated once, in
//! the file's first `session_meta` line - so parsing threads a
//! [`TranscriptContext`] through the whole file (see `docs/agent-skill-
//! conventions.md` "Skill uses" for the record shapes).

use chrono::{DateTime, Utc};

use crate::identity::AgentId;
use crate::skill_uses::{
    push_shell_reads, push_use, skill_name_from_skill_md_path, SkillInvocation, SkillTrigger,
    TranscriptContext,
};

/// Fast-path substrings a line must contain before it's worth a full JSON
/// parse.
pub(crate) const SESSION_META_MARKER: &str = "\"session_meta\"";
pub(crate) const SKILL_BLOCK_MARKER: &str = "<skill>";
pub(crate) const SKILL_MD_MARKER: &str = "SKILL.md";
pub(crate) const SKILLS_NAMESPACE_MARKER: &str = "\"skills\"";

/// The name in a user `<skill>\n<name>X</name>\n<path>P</path>...` block, or
/// `None` when `text` doesn't open with that exact shape (many other lines
/// mention `<skill>` mid-text and must not match).
fn parse_skill_block(text: &str) -> Option<&str> {
    let rest = text.strip_prefix("<skill>\n<name>")?;
    let end = rest.find("</name>")?;
    let name = &rest[..end];
    if name.is_empty() || name.contains('\n') {
        return None;
    }
    let after = &rest[end + "</name>".len()..];
    after.starts_with("\n<path>").then_some(name)
}

/// The command a `function_call` `exec_command`/`shell` call runs, from its
/// already-parsed `arguments`: `cmd`/`command`, either a plain string, or (for
/// the 3+ item `["bash", "-c"|"-lc", "<command>", ...]` shape) the third
/// item; any other array is joined with spaces.
pub(crate) fn command_from_function_call_args(args: &serde_json::Value) -> Option<String> {
    let value = args.get("cmd").or_else(|| args.get("command"))?;
    if let Some(command) = value.as_str() {
        return Some(command.to_string());
    }
    let items = value.as_array()?;
    let strings: Vec<&str> = items.iter().filter_map(|v| v.as_str()).collect();
    if strings.len() != items.len() {
        return None;
    }
    if strings.len() >= 3 {
        let shell = strings[0].rsplit('/').next().unwrap_or(strings[0]);
        if matches!(shell, "bash" | "sh" | "zsh") && matches!(strings[1], "-c" | "-lc") {
            return Some(strings[2].to_string());
        }
    }
    Some(strings.join(" "))
}

/// Parses one Codex rollout's text (newline-delimited JSON): a `User` use
/// per user `<skill>` block, a `FileRead` use per skill whose `SKILL.md` a
/// shell command reads (any string or template literal in an `exec` custom
/// tool call, or an older `exec_command`/`shell` function call), and an `Agent` use per `skills`/`read`
/// function call without a `resource`. `context` carries the session id and
/// project path across calls (see the module doc); a `session_meta` line
/// only sets it the first time it's seen (a forked file repeats it). Never
/// panics: a malformed line, or one missing a `timestamp`, is skipped rather
/// than failing the whole file.
pub fn parse_codex_uses(text: &str, context: &mut TranscriptContext) -> Vec<SkillInvocation> {
    parse_codex_uses_checked(text, context, &mut 0)
}

/// Parses history and counts corrupt JSON records without parsing a record twice.
pub fn parse_codex_uses_checked(
    text: &str,
    context: &mut TranscriptContext,
    invalid: &mut usize,
) -> Vec<SkillInvocation> {
    let mut out = Vec::new();

    for line in text.lines() {
        let Some(record) = super::checked_history_line(
            line,
            &[
                SESSION_META_MARKER,
                SKILL_BLOCK_MARKER,
                SKILL_MD_MARKER,
                SKILLS_NAMESPACE_MARKER,
            ],
            invalid,
        ) else {
            continue;
        };
        let record_type = record.get("type").and_then(|v| v.as_str());

        if record_type == Some("session_meta") {
            if context.session.is_none() {
                if let Some(payload) = record.get("payload") {
                    if let Some(id) = payload.get("id").and_then(|v| v.as_str()) {
                        if !id.is_empty() {
                            context.session = Some(id.to_string());
                        }
                    }
                    if let Some(cwd) = payload.get("cwd").and_then(|v| v.as_str()) {
                        if !cwd.is_empty() {
                            context.project_path = Some(cwd.to_string());
                        }
                    }
                }
            }
            continue;
        }
        if record_type != Some("response_item") {
            continue;
        }

        let before = out.len();
        let at = DateTime::<Utc>::UNIX_EPOCH;

        let Some(payload) = record.get("payload") else {
            continue;
        };
        match payload.get("type").and_then(|v| v.as_str()) {
            Some("message") if payload.get("role").and_then(|v| v.as_str()) == Some("user") => {
                let Some(content) = payload.get("content").and_then(|c| c.as_array()) else {
                    continue;
                };
                for item in content {
                    if item.get("type").and_then(|v| v.as_str()) != Some("input_text") {
                        continue;
                    }
                    let Some(text) = item.get("text").and_then(|v| v.as_str()) else {
                        continue;
                    };
                    if let Some(name) = parse_skill_block(text) {
                        push_use(
                            &mut out,
                            context,
                            AgentId::CODEX,
                            name,
                            SkillTrigger::User,
                            at,
                        );
                    }
                }
            }
            Some("custom_tool_call")
                if payload.get("name").and_then(|v| v.as_str()) == Some("exec") =>
            {
                let Some(input) = payload.get("input").and_then(|v| v.as_str()) else {
                    continue;
                };
                push_shell_reads(
                    &mut out,
                    context,
                    AgentId::CODEX,
                    exec_input_literals(input),
                    at,
                );
            }
            Some("function_call") => {
                let name = payload.get("name").and_then(|v| v.as_str());
                let namespace = payload.get("namespace").and_then(|v| v.as_str());
                let is_skill = namespace == Some("skills") && name == Some("read");
                let Some(args_str) = payload.get("arguments").and_then(|v| v.as_str()) else {
                    if is_skill {
                        *invalid += 1;
                    }
                    continue;
                };
                let Ok(args) = serde_json::from_str::<serde_json::Value>(args_str) else {
                    if is_skill {
                        *invalid += 1;
                    }
                    continue;
                };
                if is_skill {
                    let has_resource = args
                        .get("resource")
                        .is_some_and(|v| !v.is_null() && v.as_str() != Some(""));
                    if has_resource {
                        continue;
                    }
                    let Some(package) = args.get("package").and_then(|v| v.as_str()) else {
                        *invalid += 1;
                        continue;
                    };
                    if let Some(name) = codex_skill_name_from_package(package) {
                        push_use(
                            &mut out,
                            context,
                            AgentId::CODEX,
                            name,
                            SkillTrigger::Agent,
                            at,
                        );
                    } else {
                        *invalid += 1;
                    }
                } else if matches!(name, Some("exec_command" | "shell")) {
                    if let Some(command) = command_from_function_call_args(&args) {
                        push_shell_reads(&mut out, context, AgentId::CODEX, [command], at);
                    }
                }
            }
            _ => {}
        }
        super::validate_invocation_timestamp(&mut out, before, &record, invalid);
    }

    out
}

/// The skill name in a Codex `skills.read` `package` value: the absolute
/// path to the skill's `SKILL.md` (host provider), or `skill://<root-id>/
/// <path of the skill inside that root>` (executor provider; a root alias
/// shortens the front of the value but keeps the tail). Either way the name
/// is the folder that holds `SKILL.md`, per the agentskills spec rule that
/// the folder name equals the skill name.
pub fn codex_skill_name_from_package(package: &str) -> Option<&str> {
    if let Some(name) = skill_name_from_skill_md_path(package) {
        return Some(name);
    }

    let path = if let Some(rest) = package.strip_prefix("skill://") {
        let (_, after_root) = rest.split_once('/')?;
        if after_root.is_empty() {
            return None;
        }
        after_root
    } else {
        package
    };

    let path = path.trim_end_matches('/');
    let path = match path.strip_suffix("/SKILL.md") {
        Some(stripped) => stripped,
        None if path == "SKILL.md" => return None,
        None => path,
    };

    let name = path.rsplit('/').next().unwrap_or(path);
    if name.is_empty() || name == "." || name == ".." {
        None
    } else {
        Some(name)
    }
}

/// Stands in for a template literal's `${…}` while its text is read. The
/// shell word that holds one is then dropped: a path built from `${…}` names
/// no skill.
const TEMPLATE_HOLE: char = '\u{0}';

/// How deep `${…}` holes may nest before the rest of the input is ignored.
const MAX_TEMPLATE_NESTING: usize = 32;

type JsChars<'a> = std::iter::Peekable<std::str::Chars<'a>>;

/// Every string and template literal in a Codex `exec` custom tool call's JS
/// `input`, decoded. Code mode passes each shell command as one: to
/// `tools.exec_command({cmd: "…"})`, or to a shell helper it stored first
/// under any name (`await eval(load('s'))(`cat …`)`), so every literal is a
/// candidate command and [`push_shell_reads`] decides which ones read a
/// `SKILL.md`. Literals inside a template's `${…}` count too; in the
/// template's own text the shell word that holds a `${…}` is dropped. `//`
/// and `/* */` comments are skipped. A quoted literal ends at a raw newline
/// (invalid JS, so a quote was misread) and is dropped; an unterminated
/// template ends the scan.
pub(crate) fn exec_input_literals(input: &str) -> Vec<String> {
    let mut out = JsParts::default();
    read_js_code(&mut input.chars().peekable(), &mut out, 0);
    out.literals
}

/// The same input without its literals and comments. Code inside a
/// template's `${…}` stays. `None` when a template does not end.
pub(crate) fn exec_input_code(input: &str) -> Option<String> {
    let mut out = JsParts::default();
    read_js_code(&mut input.chars().peekable(), &mut out, 0).then_some(out.code)
}

#[derive(Default)]
struct JsParts {
    literals: Vec<String>,
    code: String,
}

/// Reads JS code, pushing each literal it passes, to the end of the input or,
/// when `nesting > 0`, to the `}` that closes the current `${`. False when
/// the input ended first.
fn read_js_code(chars: &mut JsChars, out: &mut JsParts, nesting: usize) -> bool {
    let mut braces = 0usize;
    while let Some(c) = chars.next() {
        match c {
            '"' | '\'' => out.literals.extend(read_js_quoted(chars, c)),
            '`' => match read_js_template(chars, out, nesting) {
                Some(text) => out.literals.push(text),
                None => return false,
            },
            '/' if chars.peek() == Some(&'/') => {
                chars.find(|&c| c == '\n');
            }
            '/' if chars.peek() == Some(&'*') => {
                chars.next();
                let mut prev = ' ';
                chars.find(|&c| std::mem::replace(&mut prev, c) == '*' && c == '/');
            }
            '{' => braces += 1,
            '}' if nesting > 0 && braces == 0 => return true,
            '}' => braces = braces.saturating_sub(1),
            c => out.code.push(c),
        }
    }
    nesting == 0
}

/// The decoded text of a `"…"`/`'…'` literal whose opening `quote` was just
/// read, or `None` when a raw newline or the end of input comes first.
fn read_js_quoted(chars: &mut JsChars, quote: char) -> Option<String> {
    let mut text = String::new();
    while let Some(c) = chars.next() {
        match c {
            '\\' => push_js_escape(&mut text, chars.next()?),
            '\n' => return None,
            c if c == quote => return Some(text),
            c => text.push(c),
        }
    }
    None
}

/// The decoded text of a template literal whose opening backtick was just
/// read, without the shell words that hold a `${…}`; literals inside each
/// `${…}`, and its code, go to `out`. `None` when the input ends first.
fn read_js_template(chars: &mut JsChars, out: &mut JsParts, nesting: usize) -> Option<String> {
    let mut text = String::new();
    while let Some(c) = chars.next() {
        match c {
            '\\' => push_js_escape(&mut text, chars.next()?),
            '`' => return Some(drop_template_hole_words(&text)),
            '$' if chars.peek() == Some(&'{') => {
                chars.next();
                text.push(TEMPLATE_HOLE);
                if nesting >= MAX_TEMPLATE_NESTING || !read_js_code(chars, out, nesting + 1) {
                    return None;
                }
            }
            c => text.push(c),
        }
    }
    None
}

fn push_js_escape(text: &mut String, escaped: char) {
    text.push(match escaped {
        'n' => '\n',
        't' => '\t',
        other => other,
    });
}

/// `text` without each shell word (split on whitespace and `;`/`&`/`|`, as
/// [`crate::skill_uses::skill_names_read_by_shell`] splits) that holds a
/// [`TEMPLATE_HOLE`].
fn drop_template_hole_words(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let mut word = String::new();
    for c in text.chars() {
        if c.is_whitespace() || matches!(c, ';' | '&' | '|') {
            if !word.contains(TEMPLATE_HOLE) {
                out.push_str(&word);
            }
            word.clear();
            out.push(c);
        } else {
            word.push(c);
        }
    }
    if !word.contains(TEMPLATE_HOLE) {
        out.push_str(&word);
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    proptest::proptest! {
        /// Whichever way code mode quotes a command, and after a template
        /// whose `${…}` holds braces and quotes, the command comes back whole.
        #[test]
        fn exec_input_literals_gives_back_each_quoted_command(
            command in "[ -~\n\t]{0,40}",
        ) {
            let template = command
                .replace('\\', "\\\\")
                .replace('`', "\\`")
                .replace("${", "\\${");
            let single = command
                .replace('\\', "\\\\")
                .replace('\'', "\\'")
                .replace('\n', "\\n");
            let double = serde_json::to_string(&command).unwrap();
            let before = "const sh = eval(load('sh')); await sh(`cd ${opts.dirs.map(d => `'${d}'`)[0]}`);\n";
            for call in [
                format!("tools.exec_command({{\"cmd\": {double}}})"),
                format!("tools.exec_command({{cmd: '{single}'}})"),
                format!("await eval(load('s'))(`{template}`)"),
            ] {
                let literals = exec_input_literals(&format!("{before}{call}"));
                proptest::prop_assert!(literals.contains(&command), "{call}: {literals:?}");
            }
        }
    }
}
