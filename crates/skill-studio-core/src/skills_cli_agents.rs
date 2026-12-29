//! The agent skills folders skills CLI 1.8.1 clears on `npx skills remove <name>`.
//!
//! The CLI runs `rm -rf <agent skills folder>/<name>` for every agent it knows, installed or
//! not. `ops::remove` backs up each of these before the CLI runs, so Undo can bring back a
//! folder or link Skill Studio does not scan.

use std::path::{Path, PathBuf};

use crate::identity::RootScope;
use crate::ports::{FileKind, ProcessSpec, Runtime};

/// Pinned CLI whose install, update, and removal behavior this crate supports.
///
/// To change it, set the version in `crates/skill-studio-host/skills-cli/package.json` too and
/// run `npm install --package-lock-only --ignore-scripts` there; a host test compares them.
pub const SKILLS_CLI_PACKAGE: &str = "skills@1.8.1";

/// The oldest Node.js (major, minor) [`SKILLS_CLI_PACKAGE`] declares it runs on.
pub const SKILLS_CLI_MIN_NODE: (u32, u32) = (22, 20);

/// The skills CLI's entry file inside an npm install folder.
pub const SKILLS_CLI_ENTRY: &str = "node_modules/skills/bin/cli.mjs";

/// The skills CLI's compiled code, which the entry file loads.
const SKILLS_CLI_CODE: &str = "node_modules/skills/dist/cli.mjs";

/// Where Skill Studio keeps its own copy of [`SKILLS_CLI_PACKAGE`]. The host builds the copy
/// next to this folder and renames it into place, so a folder at this path is complete.
pub fn own_skills_cli_dir(data_root: &Path) -> PathBuf {
    data_root.join("skills-cli").join(SKILLS_CLI_PACKAGE)
}

/// The process that runs an owner tool. `args` start with [`SKILLS_CLI_PACKAGE`] for the skills
/// CLI, or are dotagents' own `npx` arguments. `npx` costs about half a second before the tool
/// starts, so the skills CLI runs from Skill Studio's own copy when there is one. The choice is
/// made here, before the tool runs; a failed run is never repeated the other way.
pub(crate) fn owner_tool_process(
    rt: &Runtime,
    mut args: Vec<String>,
    cwd: Option<PathBuf>,
) -> ProcessSpec {
    let mut program = "npx".to_string();
    if args.first().is_some_and(|arg| arg == SKILLS_CLI_PACKAGE) {
        if let Some((node, entry)) = own_skills_cli(rt) {
            program = node.display().to_string();
            args[0] = entry.display().to_string();
        }
    }
    ProcessSpec {
        program,
        args,
        cwd,
        env: cli_environment(&rt.scope),
        timeout_ms: 120_000,
    }
}

/// `node` and the entry file of Skill Studio's own skills CLI. `None` in a dry run, which only
/// names the command to the user.
fn own_skills_cli(rt: &Runtime) -> Option<(PathBuf, PathBuf)> {
    let fs = rt.ports.fs.as_ref();
    let copy = own_skills_cli_dir(rt.scope.data_root.as_deref()?);
    let entry = copy.join(SKILLS_CLI_ENTRY);
    let is_file = |path: &Path| {
        fs.symlink_metadata(path)
            .is_ok_and(|facts| facts.kind == FileKind::File)
    };
    if fs.is_dry_run() || !is_file(&entry) || !is_file(&copy.join(SKILLS_CLI_CODE)) {
        return None;
    }
    let node = rt.ports.tools.as_ref()?.find_binary("node")?;
    Some((node, entry))
}

/// From skills CLI 1.8.1 `dist/cli.mjs`, the `agents` table. Folders the CLI reads from an env
/// var (see [`cli_env_pins`]) are listed at their default location: `ops::remove` pins those
/// vars when it runs the CLI, so the CLI deletes where this table says.
///
/// Each row is (agent, global folder relative to the home, project folder relative to the
/// project). A global folder of `None` means the CLI has none for the agent and falls back to
/// the project folder under its working folder, the home. Agent names are the CLI's own keys.
const AGENTS: &[(&str, Option<&str>, &str)] = &[
    (
        "aider-desk",
        Some(".aider-desk/skills"),
        ".aider-desk/skills",
    ),
    ("amp", Some(".config/agents/skills"), ".agents/skills"),
    (
        "antigravity",
        Some(".gemini/config/skills"),
        ".agents/skills",
    ),
    (
        "antigravity-cli",
        Some(".gemini/config/skills"),
        ".agents/skills",
    ),
    ("astrbot", Some(".astrbot/data/skills"), "data/skills"),
    (
        "autohand-code",
        Some(".autohand/skills"),
        ".autohand/skills",
    ),
    ("augment", Some(".augment/skills"), ".augment/skills"),
    ("bob", Some(".bob/skills"), ".bob/skills"),
    ("claude-code", Some(".claude/skills"), ".claude/skills"),
    ("openclaw", Some(".openclaw/skills"), "skills"),
    ("cline", Some(".agents/skills"), ".agents/skills"),
    (
        "codearts-agent",
        Some(".codeartsdoer/skills"),
        ".codeartsdoer/skills",
    ),
    ("codebuddy", Some(".codebuddy/skills"), ".codebuddy/skills"),
    ("codemaker", Some(".codemaker/skills"), ".codemaker/skills"),
    (
        "codestudio",
        Some(".codestudio/skills"),
        ".codestudio/skills",
    ),
    ("codex", Some(".agents/skills"), ".agents/skills"),
    (
        "command-code",
        Some(".commandcode/skills"),
        ".commandcode/skills",
    ),
    ("continue", Some(".continue/skills"), ".continue/skills"),
    ("cortex", Some(".snowflake/cortex/skills"), ".cortex/skills"),
    ("crush", Some(".config/crush/skills"), ".crush/skills"),
    ("cursor", Some(".cursor/skills"), ".agents/skills"),
    (
        "deepagents",
        Some(".deepagents/agent/skills"),
        ".agents/skills",
    ),
    ("devin", Some(".config/devin/skills"), ".devin/skills"),
    ("dexto", Some(".agents/skills"), ".agents/skills"),
    ("droid", Some(".factory/skills"), ".agents/skills"),
    ("eve", None, "agent/skills"),
    ("firebender", Some(".firebender/skills"), ".agents/skills"),
    ("forgecode", Some(".forge/skills"), ".forge/skills"),
    ("fx", Some(".agents/skills"), ".agents/skills"),
    ("gemini-cli", Some(".gemini/skills"), ".agents/skills"),
    ("github-copilot", Some(".copilot/skills"), ".agents/skills"),
    ("goose", Some(".config/goose/skills"), ".goose/skills"),
    ("grok", Some(".grok/skills"), ".grok/skills"),
    ("hermes-agent", Some(".hermes/skills"), ".hermes/skills"),
    (
        "inference-sh",
        Some(".inferencesh/skills"),
        ".inferencesh/skills",
    ),
    ("jazz", Some(".jazz/skills"), ".jazz/skills"),
    ("junie", Some(".junie/skills"), ".junie/skills"),
    ("iflow-cli", Some(".iflow/skills"), ".iflow/skills"),
    ("kilo", Some(".kilo/skills"), ".agents/skills"),
    (
        "kimchi",
        Some(".config/kimchi/harness/skills"),
        ".kimchi/skills",
    ),
    ("kimi-code-cli", Some(".agents/skills"), ".agents/skills"),
    ("kiro-cli", Some(".kiro/skills"), ".kiro/skills"),
    ("kode", Some(".kode/skills"), ".kode/skills"),
    ("lingma", Some(".lingma/skills"), ".lingma/skills"),
    ("loaf", Some(".agents/skills"), ".agents/skills"),
    ("mcpjam", Some(".mcpjam/skills"), ".mcpjam/skills"),
    ("minimax-code", Some(".minimax/skills"), ".minimax/skills"),
    ("mistral-vibe", Some(".vibe/skills"), ".vibe/skills"),
    ("moxby", Some(".moxby/skills"), ".moxby/skills"),
    ("mux", Some(".mux/skills"), ".mux/skills"),
    (
        "opencode",
        Some(".config/opencode/skills"),
        ".agents/skills",
    ),
    ("openhands", Some(".openhands/skills"), ".openhands/skills"),
    ("ona", Some(".ona/skills"), ".ona/skills"),
    ("pi", Some(".agents/skills"), ".agents/skills"),
    (
        "posit-assistant",
        Some(".posit/assistant/skills"),
        ".posit/assistant/skills",
    ),
    ("qoder", Some(".qoder/skills"), ".qoder/skills"),
    ("qoder-cn", Some(".qoder-cn/skills"), ".qoder/skills"),
    ("qwen-code", Some(".qwen/skills"), ".qwen/skills"),
    ("replit", Some(".config/agents/skills"), ".agents/skills"),
    ("reasonix", Some(".reasonix/skills"), ".reasonix/skills"),
    ("rovodev", Some(".rovodev/skills"), ".rovodev/skills"),
    ("roo", Some(".roo/skills"), ".roo/skills"),
    ("sarvam-code", Some(".agents/skills"), ".agents/skills"),
    (
        "tabnine-cli",
        Some(".tabnine/agent/skills"),
        ".tabnine/agent/skills",
    ),
    ("terramind", Some(".terramind/skills"), ".terramind/skills"),
    ("tinycloud", Some(".tinycloud/skills"), ".tinycloud/skills"),
    ("trae", Some(".trae/skills"), ".trae/skills"),
    ("trae-cn", Some(".trae-cn/skills"), ".trae/skills"),
    ("warp", Some(".agents/skills"), ".agents/skills"),
    (
        "windsurf",
        Some(".codeium/windsurf/skills"),
        ".windsurf/skills",
    ),
    ("zed", Some(".agents/skills"), ".agents/skills"),
    ("zcode", Some(".zcode/skills"), ".zcode/skills"),
    ("zencoder", Some(".zencoder/skills"), ".zencoder/skills"),
    ("zenflow", Some(".zencoder/skills"), ".zencoder/skills"),
    ("neovate", Some(".neovate/skills"), ".neovate/skills"),
    ("pochi", Some(".pochi/skills"), ".pochi/skills"),
    ("promptscript", None, ".agents/skills"),
    ("adal", Some(".adal/skills"), ".adal/skills"),
    ("universal", Some(".config/agents/skills"), ".agents/skills"),
    // The CLI picks one OpenClaw home by which of these exists.
    ("openclaw", Some(".clawdbot/skills"), "skills"),
    ("openclaw", Some(".moltbot/skills"), "skills"),
];

/// Whether `path` is in an `OpenClaw` home the CLI does not pick, so leaves alone: it picks the
/// first of these that exists.
pub(crate) fn in_unpicked_openclaw_home(
    fs: &dyn crate::ports::ScopeFs,
    home: &Path,
    path: &Path,
) -> bool {
    [".openclaw", ".clawdbot", ".moltbot"]
        .map(|name| home.join(name))
        .iter()
        .skip_while(|folder| fs.canonicalize(folder).is_err())
        .skip(1)
        .any(|folder| path.starts_with(folder))
}

/// The env vars skills CLI 1.8.1 reads agent skills folders from, each set to the folder this
/// table assumes: the default under `home`, and Codex's own directory as the adapter resolved
/// it (`codex_home`). `ops::remove` hands these to the CLI, replacing whatever the process
/// inherited, so a `VIBE_HOME` or `XDG_CONFIG_HOME` the user set cannot send the CLI's
/// `rm -rf` to a folder that was not backed up.
pub fn cli_env_pins(home: &Path, codex_home: &Path) -> Vec<(String, String)> {
    [
        ("XDG_CONFIG_HOME", home.join(".config")),
        ("CODEX_HOME", codex_home.to_path_buf()),
        ("CLAUDE_CONFIG_DIR", home.join(".claude")),
        ("VIBE_HOME", home.join(".vibe")),
        ("HERMES_HOME", home.join(".hermes")),
        ("AUTOHAND_HOME", home.join(".autohand")),
        ("GROK_HOME", home.join(".grok")),
        ("REASONIX_HOME", home.join(".reasonix")),
        ("SARVAM_HOME", home.join(".sarvam")),
    ]
    .into_iter()
    .map(|(name, folder)| (name.to_string(), folder.display().to_string()))
    .collect()
}

/// Pins installer and lock paths to the runtime scope for both skills and dotagents.
pub(crate) fn cli_environment(scope: &crate::scope::NormalizedScope) -> Vec<(String, String)> {
    let home = &scope.home.lexical;
    let mut env = cli_env_pins(home, &scope.codex_home);
    for (name, relative) in [
        ("CLAUDE_CONFIG_DIR", ".claude"),
        ("PI_CODING_AGENT_DIR", ".pi/agent"),
        ("GROK_HOME", ".grok"),
    ] {
        env.retain(|(key, _)| key != name);
        env.push((
            name.into(),
            scope
                .global_root_path(Path::new(relative))
                .display()
                .to_string(),
        ));
    }
    env.extend([
        ("HOME".to_string(), home.display().to_string()),
        (
            "DOTAGENTS_HOME".to_string(),
            home.join(".agents").display().to_string(),
        ),
        // skills uses HOME/.agents/.skill-lock.json when XDG_STATE_HOME is empty.
        ("XDG_STATE_HOME".to_string(), String::new()),
    ]);
    env
}

/// Every `<agent skills folder>/<name>` the CLI deletes for a removal in `scope`, without
/// duplicates. `name` must be the CLI's sanitized folder name. A global removal runs the CLI
/// in `home`, so an agent with no global folder resolves under `home`.
pub fn cli_removal_targets(
    home: &Path,
    _codex_home: &Path,
    scope: &RootScope,
    name: &str,
) -> Vec<PathBuf> {
    let mut targets: Vec<PathBuf> = Vec::new();
    for &(_, global, project_folder) in AGENTS {
        let folder = match scope {
            RootScope::Global => home.join(global.unwrap_or(project_folder)),
            RootScope::Project(project) => project.0.join(project_folder),
        };
        let target = folder.join(name);
        if !targets.contains(&target) {
            targets.push(target);
        }
    }
    targets
}
