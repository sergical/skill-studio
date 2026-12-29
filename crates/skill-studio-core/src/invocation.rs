//! Invocation edits preserve all bytes outside the requested scalar values.
use serde_json::Value;

use crate::frontmatter::{
    invocation_policy, parse_frontmatter, InvocationPolicy, SkillFrontmatter,
};
use crate::yaml;

fn key_value(line: &str, key: &str) -> Option<usize> {
    let (name, _) = line.split_once(':')?;
    let parsed: String = yaml::from_str(name.trim()).ok()?;
    (parsed == key).then_some(name.len() + 1)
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
            let leading = rest.len() - rest.trim_start_matches([' ', '\t']).len();
            let value = rest.trim_start_matches([' ', '\t']);
            let len = value
                .find(|c: char| c.is_whitespace() || c == '#')
                .unwrap_or(value.len());
            if !matches!(&value[..len], "true" | "false" | "0" | "1") {
                return Err(
                    "unsupported invocation YAML layout; use a block mapping with boolean values"
                        .into(),
                );
            }
            let at = offset + colon + leading;
            return Ok(format!(
                "{}{}{}",
                &content[..at],
                flag,
                &content[at + len..]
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

/// `metadata["opencode/autoinvoke"]`, which `OpenCode` reads before
/// `disable-model-invocation`.
pub(crate) fn opencode_autoinvoke(frontmatter: &SkillFrontmatter) -> Option<bool> {
    let metadata = frontmatter.metadata.as_ref()?;
    match metadata.get("opencode/autoinvoke")? {
        yaml::Value::Bool(b) => Some(*b),
        yaml::Value::U64(n @ (0 | 1)) => Some(*n == 1),
        yaml::Value::I64(n @ (0 | 1)) => Some(*n == 1),
        _ => None,
    }
}

/// Whether Codex, with `content` as `agents/openai.yaml`, starts the skill
/// only when asked. An empty text is a missing file.
pub(crate) fn codex_yaml_is_manual(content: &str) -> Result<bool, String> {
    let codex = parse_yaml(content)?;
    Ok(codex
        .get("policy")
        .and_then(|policy| policy.get("allow_implicit_invocation"))
        .and_then(Value::as_bool)
        == Some(false))
}

/// `lines` joined, without the ones in `drop`.
fn without_lines(lines: &[&str], drop: std::ops::RangeInclusive<usize>) -> String {
    lines
        .iter()
        .enumerate()
        .filter(|(i, _)| !drop.contains(i))
        .map(|(_, line)| *line)
        .collect()
}

/// The line of `key` at the top level of `lines`.
fn top_level_line(lines: &[&str], key: &str) -> Option<usize> {
    lines
        .iter()
        .position(|line| !line.starts_with(' ') && key_value(line, key).is_some())
}

/// `block` first, then as it can have been before an invocation edit wrote
/// the value at `keys`: with the other value and, when an edit adds the key
/// where it was missing, without its line.
fn block_before_flag_edit(block: &str, keys: &[&str], edit_adds_key: bool) -> Vec<String> {
    let mut forms = vec![block.to_owned()];
    let Ok(parsed) = parse_yaml(block) else {
        return forms;
    };
    let value = keys.iter().try_fold(&parsed, |node, key| node.get(*key));
    let Some(flag) = value.and_then(Value::as_bool) else {
        return forms;
    };
    forms.extend(patch_flag(block, keys, !flag));
    if let (true, [key]) = (edit_adds_key, keys) {
        let lines: Vec<_> = block.split_inclusive('\n').collect();
        if let Some(i) = top_level_line(&lines, key) {
            forms.push(without_lines(&lines, i..=i));
        }
    }
    forms
}

/// Every text `SKILL.md` can have had before [`rewrite_invocation_frontmatter`]
/// made it `content`, `content` first.
pub fn skill_md_before_invocation_edit(content: &str) -> Vec<String> {
    let lines: Vec<_> = content.split_inclusive('\n').collect();
    let close = lines.iter().skip(1).position(|l| l.trim() == "---");
    let (Some("---"), Some(close)) = (lines.first().map(|l| l.trim()), close) else {
        return vec![content.to_owned()];
    };
    let (head, rest) = (lines[0], lines[close + 1..].concat());
    let mut blocks = vec![lines[1..=close].concat()];
    for (keys, edit_adds_key) in [
        (&["disable-model-invocation"][..], true),
        (&["user-invocable"], true),
        (&["metadata", "opencode/autoinvoke"], false),
    ] {
        blocks = blocks
            .iter()
            .flat_map(|block| block_before_flag_edit(block, keys, edit_adds_key))
            .collect();
    }
    blocks
        .into_iter()
        .map(|block| format!("{head}{block}{rest}"))
        .collect()
}

/// Every text `agents/openai.yaml` can have had before [`rewrite_codex_yaml`]
/// made it `content`, `content` first. `None`: there was no file.
pub fn codex_yaml_before_invocation_edit(content: &str) -> Vec<Option<String>> {
    const KEYS: [&str; 2] = ["policy", "allow_implicit_invocation"];
    let mut forms = block_before_flag_edit(content, &KEYS, false);
    if forms.len() == 1 {
        return forms.into_iter().map(Some).collect();
    }
    let lines: Vec<_> = content.split_inclusive('\n').collect();
    let policy = top_level_line(&lines, KEYS[0]);
    let key = policy.and_then(|policy| {
        (policy + 1..lines.len()).find(|&i| key_value(lines[i].trim_start(), KEYS[1]).is_some())
    });
    let (Some(policy), Some(key)) = (policy, key) else {
        return forms.into_iter().map(Some).collect();
    };
    let only_key = parse_yaml(content).is_ok_and(|yaml| {
        yaml["policy"]
            .as_object()
            .is_some_and(|policy| policy.len() == 1)
    });
    let removed = without_lines(&lines, if only_key { policy } else { key }..=key);
    if removed.trim().is_empty() {
        return forms.into_iter().map(Some).chain([None]).collect();
    }
    if key + 1 == lines.len() {
        // The edit ends the last line before it adds its own.
        let unended = removed.trim_end_matches('\n').trim_end_matches('\r');
        forms.push(unended.to_owned());
    }
    forms.push(removed);
    forms.into_iter().map(Some).collect()
}
