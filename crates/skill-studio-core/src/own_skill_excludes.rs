//! Keeps dotagents from writing over the person's own shared skills.
//!
//! A `name = "*"` entry in `agents.toml` installs every skill its source has,
//! also over a folder of the same name that dotagents did not write. Its
//! `exclude` list stops that, so each dotagents run that installs gets the
//! names of the person's own skills there, and `agents.toml` gets its text
//! back when the run ends.

use std::path::Path;

use crate::error::CoreError;
use crate::identity::{RootScope, UNIVERSAL_ROOT_RELATIVE};
use crate::ops_park_dotagents::{
    add_exclude, excludes, lift_exclude, lists_explicitly, manifest_dir, parse, read_manifest,
    read_text, render_checked, row_name, row_str, rows, write_text,
};
use crate::ports::{ExclusiveGuard, Runtime};

/// Calls `run`, a dotagents command that installs, while each `*` entry
/// excludes the person's own shared skills.
pub(crate) fn with_own_skills_excluded<T>(
    rt: &Runtime,
    guard: &ExclusiveGuard,
    scope: &RootScope,
    run: impl FnOnce() -> Result<T, CoreError>,
) -> Result<T, CoreError> {
    let fs = rt.ports.fs.as_ref();
    let link = manifest_dir(rt, scope).join("agents.toml");
    let config = crate::ports::resolve_config_link(fs, &link)?;
    let Some((text, before)) = read_manifest(fs, &config)? else {
        return run();
    };
    if !lists_explicitly(&before, "*") {
        return run();
    }
    let own = own_skill_names(rt, scope, &before)?;
    let mut doc = before.clone();
    for row in wildcard_rows(&mut doc) {
        for name in &own {
            if !excludes(row, name) {
                add_exclude(row, name);
            }
        }
    }
    let edited = render_checked(&config, &doc, text.contains("\r\n"))?;
    if own.is_empty() || edited == text {
        return run();
    }
    write_text(rt, guard, &config, &edited)?;
    let result = run();
    match read_text(fs, &config)? {
        Some(now) if now == edited => write_text(rt, guard, &config, &text)?,
        // The person or `dotagents add` changed the file meanwhile.
        Some(now) => {
            let cleaned = without_added(&config, &now, &before, &own)?;
            if cleaned != now {
                write_text(rt, guard, &config, &cleaned)?;
            }
        }
        None => {}
    }
    result
}

/// The shared skills that neither `agents.lock` nor an entry of their own in
/// `agents.toml` names, linked ones too.
fn own_skill_names(
    rt: &Runtime,
    scope: &RootScope,
    config: &toml_edit::DocumentMut,
) -> Result<Vec<String>, CoreError> {
    let fs = rt.ports.fs.as_ref();
    let root = crate::ops_install::scope_root(rt, scope).join(UNIVERSAL_ROOT_RELATIVE);
    let locked = crate::dotagents_ledger::read_dotagents_ledger(fs, &manifest_dir(rt, scope))?;
    let mut names = crate::ops_update::skill_folder_names(fs, &root)?;
    // On a disk that ignores case, a source's `fresh` also writes over `Fresh`.
    let lowercase = names.iter().map(|name| name.to_ascii_lowercase());
    let lowercase = lowercase.filter(|name| fs.symlink_metadata(&root.join(name)).is_ok());
    names.extend(lowercase.collect::<Vec<_>>());
    names.sort();
    names.dedup();
    names.retain(|name| {
        is_dotagents_name(name)
            && !lists_explicitly(config, name)
            && !locked.iter().any(|row| row.name == *name)
    });
    Ok(names)
}

/// dotagents' `SKILL_NAME_PATTERN`. It refuses the whole file over any other
/// name in `exclude`, and installs no skill of such a name.
fn is_dotagents_name(name: &str) -> bool {
    name.starts_with(|c: char| c.is_ascii_alphanumeric())
        && name
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || "._-".contains(c))
}

fn wildcard_rows(doc: &mut toml_edit::DocumentMut) -> impl Iterator<Item = &mut toml_edit::Table> {
    doc.get_mut("skills")
        .and_then(toml_edit::Item::as_array_of_tables_mut)
        .into_iter()
        .flat_map(toml_edit::ArrayOfTables::iter_mut)
        .filter(|row| row_name(row) == Some("*"))
}

/// `now` without the names that the run added to `before`.
fn without_added(
    config: &Path,
    now: &str,
    before: &toml_edit::DocumentMut,
    own: &[String],
) -> Result<String, CoreError> {
    let mut doc = parse(config, now)?;
    for row in wildcard_rows(&mut doc) {
        let same_entry = |old: &&toml_edit::Table| {
            ["name", "source", "path"]
                .iter()
                .all(|key| row_str(old, key) == row_str(row, key))
        };
        let old: Vec<_> = rows(before).filter(same_entry).collect();
        let Some(list) = row
            .get_mut("exclude")
            .and_then(toml_edit::Item::as_array_mut)
        else {
            continue;
        };
        for name in own {
            if !old.iter().any(|old| excludes(old, name)) {
                lift_exclude(list, name);
            }
        }
        if list.is_empty() && old.iter().all(|old| old.get("exclude").is_none()) {
            row.remove("exclude");
        }
    }
    render_checked(config, &doc, now.contains("\r\n"))
}
