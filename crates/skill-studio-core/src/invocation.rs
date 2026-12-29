//! Invocation edits preserve all bytes outside the requested scalar values.
use serde_json::Value;

use crate::frontmatter::{invocation_policy, parse_frontmatter, InvocationPolicy};
use crate::yaml;

fn key_value(line: &str, key: &str) -> Option<usize> {
    let (name, _) = line.split_once(':')?;
    let parsed: String = yaml::from_str(name.trim()).ok()?;
    (parsed == key).then_some(name.len() + 1)
}

/// Where the scalar is in `rest`, the part of a line after its key.
fn value_span(rest: &str) -> std::ops::Range<usize> {
    let start = rest.len() - rest.trim_start_matches([' ', '\t']).len();
    let len = rest[start..].find(|c: char| c.is_whitespace() || c == '#');
    start..len.map_or(rest.len(), |len| start + len)
}

fn parse_yaml(content: &str) -> Result<Value, String> {
    if content.trim().is_empty() {
        Ok(Value::Object(serde_json::Map::new()))
    } else {
        yaml::from_str(content).map_err(|e| e.to_string())
    }
}

fn set_value(root: &mut Value, keys: &[&str], flag: bool) -> Result<(), String> {
    let map = root
        .as_object_mut()
        .ok_or("invocation YAML is not a mapping")?;
    if keys.len() == 1 {
        map.insert(keys[0].into(), flag.into());
    } else {
        let child = map
            .entry(keys[0])
            .or_insert_with(|| Value::Object(serde_json::Map::new()));
        set_value(child, &keys[1..], flag)?;
    }
    Ok(())
}

fn patch_block(content: &str, keys: &[&str], flag: bool) -> Result<String, String> {
    let sep = if content.contains("\r\n") {
        "\r\n"
    } else {
        "\n"
    };
    let lines: Vec<_> = content.split_inclusive('\n').collect();
    let mut start = 0;
    let mut end = lines.len();
    let mut indent = 0;
    let mut offset = 0;
    for (depth, key) in keys.iter().enumerate() {
        let found = (start..end).find(|&i| {
            let line = lines[i];
            line.len() - line.trim_start_matches(' ').len() == indent
                && key_value(line.trim_start_matches(' '), key).is_some()
        });
        let Some(i) = found else {
            let insertion = if keys.len() == 1 {
                lines
                    .iter()
                    .position(|line| key_value(line, "description").is_some())
                    .map_or(end, |description| {
                        (description + 1..end)
                            .find(|&j| {
                                !lines[j].trim().is_empty()
                                    && !lines[j].starts_with([' ', '\t', '#'])
                            })
                            .unwrap_or(end)
                    })
            } else {
                end
            };
            let at: usize = lines[..insertion].iter().map(|l| l.len()).sum();
            let mut addition = String::new();
            if at > 0 && !content[..at].ends_with('\n') {
                addition.push_str(sep);
            }
            for (j, key) in keys[depth..].iter().enumerate() {
                addition.push_str(&" ".repeat(indent + j * 2));
                addition.push_str(key);
                addition.push(':');
                if depth + j + 1 == keys.len() {
                    addition.push_str(if flag { " true" } else { " false" });
                }
                addition.push_str(sep);
            }
            return Ok(format!("{}{}{}", &content[..at], addition, &content[at..]));
        };
        offset = lines[..i].iter().map(|l| l.len()).sum::<usize>() + indent;
        let line = lines[i].trim_start_matches(' ');
        let colon = key_value(line, key).ok_or("invocation key has no editable span")?;
        let rest = &line[colon..];
        if depth + 1 == keys.len() {
            let value = value_span(rest);
            if !matches!(&rest[value.clone()], "true" | "false" | "0" | "1") {
                return Err(
                    "unsupported invocation YAML layout; use a block mapping with boolean values"
                        .into(),
                );
            }
            let at = offset + colon;
            return Ok(format!(
                "{}{}{}",
                &content[..at + value.start],
                flag,
                &content[at + value.end..]
            ));
        }
        if !rest.trim().is_empty() && !rest.trim_start().starts_with('#') {
            return Err("unsupported invocation YAML layout; use a block mapping".into());
        }
        start = i + 1;
        end = (start..end)
            .find(|&j| {
                let line = lines[j];
                !line.trim().is_empty()
                    && !line.trim_start().starts_with('#')
                    && line.len() - line.trim_start_matches(' ').len() <= indent
            })
            .unwrap_or(end);
        indent = lines[start..end]
            .iter()
            .find(|l| !l.trim().is_empty() && !l.trim_start().starts_with('#'))
            .map_or(indent + 2, |l| l.len() - l.trim_start_matches(' ').len());
    }
    Err(format!("invocation key has no editable span at {offset}"))
}

fn patch_flag(content: &str, keys: &[&str], flag: bool) -> Result<String, String> {
    let mut intended = parse_yaml(content)?;
    let value = keys.iter().try_fold(&intended, |node, key| node.get(*key));
    if value.and_then(Value::as_bool) == Some(flag) {
        return Ok(content.to_owned());
    }
    set_value(&mut intended, keys, flag)?;
    let out = patch_block(content, keys, flag)?;
    if parse_yaml(&out)? != intended {
        return Err(
            "unsupported invocation YAML layout; proposed edit does not match the requested policy"
                .into(),
        );
    }
    Ok(out)
}

/// Change invocation scalar values without removing comments or line endings.
pub fn rewrite_invocation_frontmatter(
    content: &str,
    policy: InvocationPolicy,
) -> Result<String, String> {
    let lines: Vec<_> = content.split_inclusive('\n').collect();
    if lines.first().map(|l| l.trim()) != Some("---") {
        return Err("SKILL.md has no frontmatter to edit".into());
    }
    let close = lines
        .iter()
        .enumerate()
        .skip(1)
        .find(|(_, l)| l.trim() == "---")
        .map(|(i, _)| i)
        .ok_or("SKILL.md frontmatter has no closing `---`")?;
    let mut body = lines[1..close].concat();
    let original = parse_yaml(&body)?;
    for (key, flag) in [
        (
            "disable-model-invocation",
            policy == InvocationPolicy::UserOnly,
        ),
        ("user-invocable", policy != InvocationPolicy::ModelOnly),
    ] {
        if original.get(key).is_some()
            || (key == "disable-model-invocation" && flag)
            || (key == "user-invocable" && !flag)
        {
            body = patch_flag(&body, &[key], flag)?;
        }
    }
    if original
        .get("metadata")
        .and_then(|m| m.get("opencode/autoinvoke"))
        .is_some_and(|value| {
            value.as_bool().or_else(|| value.as_i64().map(|n| n == 1))
                != Some(policy != InvocationPolicy::UserOnly)
        })
    {
        body = patch_flag(
            &body,
            &["metadata", "opencode/autoinvoke"],
            policy != InvocationPolicy::UserOnly,
        )?;
    }
    let out = format!("{}{}{}", lines[0], body, lines[close..].concat());
    let parsed = parse_frontmatter(&out);
    let rewritten = parsed
        .as_frontmatter()
        .ok_or("Rewritten frontmatter failed to parse back")?;
    if invocation_policy(Some(rewritten)).0 != policy {
        return Err(
            "Rewritten frontmatter does not round-trip to the requested invocation policy".into(),
        );
    }
    Ok(out)
}

/// Update only the Codex policy value, refusing layouts without a safe span.
pub fn rewrite_codex_yaml(content: &str, manual: bool) -> Result<String, String> {
    if !manual {
        let yaml = parse_yaml(content)?;
        if yaml.as_object().is_some_and(|root| {
            root.get("policy").is_none_or(|policy| {
                policy
                    .as_object()
                    .is_some_and(|p| !p.contains_key("allow_implicit_invocation"))
            })
        }) {
            // Codex already permits implicit invocation when the setting is absent.
            return Ok(content.to_owned());
        }
    }
    patch_flag(content, &["policy", "allow_implicit_invocation"], !manual)
}

/// What the two files of a skill held before an invocation edit.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BeforeInvocationEdit {
    /// `SKILL.md`.
    pub skill_md: String,
    /// `agents/openai.yaml`; `None` when there was no such file.
    pub codex_yaml: Option<String>,
    /// These files said something else than the edited ones.
    pub other_setting: bool,
}

/// `content`, and guesses at what it was before an edit wrote the line of
/// `key`: another of `values` there, or no such line.
fn guesses_before_edit(content: &str, key: &str, nested: bool, values: &[&str]) -> Vec<String> {
    let lines: Vec<_> = content.split_inclusive('\n').collect();
    let found = lines.iter().enumerate().find_map(|(i, line)| {
        let name = line.trim_start_matches(' ');
        let indent = line.len() - name.len();
        let colon = key_value(name, key).filter(|_| (indent > 0) == nested)?;
        Some((i, indent + colon))
    });
    let mut guesses = vec![content.to_owned()];
    let Some((i, colon)) = found else {
        return guesses;
    };
    let (before, line, after) = (lines[..i].concat(), lines[i], lines[i + 1..].concat());
    let value = value_span(&line[colon..]);
    let (name, rest) = (&line[..colon + value.start], &line[colon + value.end..]);
    guesses.extend(
        values
            .iter()
            .map(|value| format!("{before}{name}{value}{rest}{after}")),
    );
    guesses.push(format!("{before}{after}"));
    if i > 0 && lines[i - 1].trim_end() == "policy:" {
        guesses.push(lines[..i - 1].concat() + &after);
    }
    guesses
}

/// Every state of a skill's two files that invocation edits turn into exactly
/// `skill_md` and `codex_yaml`, these two included. The functions that write
/// the setting decide it: any other difference, also a comment on the
/// setting's own line, is a person's edit.
pub fn before_invocation_edit(
    skill_md: &str,
    codex_yaml: Option<&str>,
) -> Vec<BeforeInvocationEdit> {
    use InvocationPolicy::{Both, ModelOnly, UserOnly};
    let policy = invocation_policy(parse_frontmatter(skill_md).as_frontmatter()).0;
    let mut skill_mds = vec![skill_md.to_owned()];
    for (key, nested, values) in [
        ("disable-model-invocation", false, &["true", "false"][..]),
        ("user-invocable", false, &["true", "false"]),
        ("opencode/autoinvoke", true, &["true", "false", "0", "1"]),
    ] {
        skill_mds = skill_mds
            .iter()
            .flat_map(|text| guesses_before_edit(text, key, nested, values))
            .collect();
    }
    let codex_text = codex_yaml.unwrap_or_default();
    let key = "allow_implicit_invocation";
    let mut codex_yamls = Vec::new();
    // The edit ends the file's last line before it adds its own.
    for guess in guesses_before_edit(codex_text, key, true, &["true", "false"]) {
        if let Some(text) = guess.strip_suffix('\n') {
            codex_yamls.push(text.trim_end_matches('\r').to_owned());
        }
        codex_yamls.push(guess);
    }
    let write_md = |text: &str, policy| rewrite_invocation_frontmatter(text, policy);
    let write_codex = |text: &str, policy| rewrite_codex_yaml(text, policy == UserOnly);

    let mut before = Vec::new();
    // Two edits: the first can add a key that the second changes.
    for first in [Both, UserOnly, ModelOnly] {
        let makes = |write: &dyn Fn(&str, InvocationPolicy) -> Result<String, String>,
                     text: &str,
                     now: &str| {
            write(text, first)
                .and_then(|text| write(&text, policy))
                .is_ok_and(|text| text == now)
        };
        for skill_md in skill_mds.iter().filter(|t| makes(&write_md, t, skill_md)) {
            for codex in codex_yamls
                .iter()
                .filter(|t| makes(&write_codex, t, codex_text))
            {
                let state = BeforeInvocationEdit {
                    skill_md: skill_md.clone(),
                    codex_yaml: codex_yaml
                        .is_some_and(|now| !codex.is_empty() || now.is_empty())
                        .then(|| codex.clone()),
                    other_setting: write_md(skill_md, policy).as_ref() != Ok(skill_md)
                        || write_codex(codex, policy).as_ref() != Ok(codex),
                };
                if !before.contains(&state) {
                    before.push(state);
                }
            }
        }
    }
    before
}
