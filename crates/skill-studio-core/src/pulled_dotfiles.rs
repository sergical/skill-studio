//! What to do in the user's dotfiles after Pull changed a skill that chezmoi
//! keeps. chezmoi owns its source, so Skill Studio names the steps and writes
//! nothing there. Without them, `chezmoi apply` brings the old text back while
//! the fork already counts as updated.
use std::path::{Path, PathBuf};

use crate::fsops::StageFile;
use crate::listing_visibility::chezmoi_source;
use crate::pack_export::shell_word;
use crate::ports::Runtime;

/// The steps for the files that differ between `before` and `after` in the
/// skill folder `live`. `None` when chezmoi does not keep that folder.
pub(crate) fn dotfiles_steps(
    rt: &Runtime,
    live: &Path,
    before: &[StageFile],
    after: &[StageFile],
) -> Option<String> {
    let source = chezmoi_source(rt, live)?;
    let word = |path: &Path| shell_word(&path.to_string_lossy());
    let command = |start: &str, files: &[PathBuf]| {
        let files: Vec<_> = files.iter().map(|file| word(file)).collect();
        (!files.is_empty()).then(|| format!("  {start} {}", files.join(" ")))
    };
    let (mut to_add, mut to_forget, mut by_hand) = (Vec::new(), Vec::new(), Vec::new());
    for file in after.iter().filter(|file| !before.contains(file)) {
        let path = live.join(&file.relative);
        match chezmoi_source(rt, &path).filter(|source| is_built(source)) {
            Some(source) => by_hand.push(format!(
                "  Edit {} by hand, because it is a template. This shows the change: chezmoi diff --reverse {}",
                source.display(),
                word(&path)
            )),
            None => to_add.push(path),
        }
    }
    for old in before {
        if after.iter().any(|file| file.relative == old.relative) {
            continue;
        }
        let path = live.join(&old.relative);
        match chezmoi_source(rt, &path) {
            Some(source) if is_built(&source) => by_hand.push(format!(
                "  Upstream removed the file that the template {} makes. Look at the template before you delete it.",
                source.display()
            )),
            Some(_) => to_forget.push(path),
            None => {}
        }
    }
    let mut lines = vec![format!(
        "chezmoi keeps this skill in {}. Bring the update there too, or the next `chezmoi apply` can put the old text back:",
        source.display()
    )];
    lines.extend(command("chezmoi add", &to_add));
    lines.extend(command("chezmoi forget --force", &to_forget));
    lines.extend(by_hand);
    Some(lines.join("\n"))
}

/// True when chezmoi builds the file from this source, so `chezmoi add` would
/// replace the template or script with its result, and `chezmoi forget` would
/// delete logic that exists nowhere else.
fn is_built(source: &Path) -> bool {
    let name = source.file_name().unwrap_or_default().to_string_lossy();
    name.ends_with(".tmpl") || name.starts_with("modify_")
}
