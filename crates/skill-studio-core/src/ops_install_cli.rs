//! `Dotagents`/`SkillsSh`'s half of `ops_install`: the argv/cwd each CLI
//! wants (see [`cli_args_and_cwd`]) and the spawner call that runs it (see
//! [`install_via_cli`]), split out of `ops_install.rs` so that file stays
//! under the crate's line-count convention - re-exported from `ops_install`,
//! so every other caller's path is unchanged.

use std::path::{Path, PathBuf};

use crate::dto::{InstallLinkMode, InstallMethod, InstallRequest};
use crate::error::{CoreError, ErrorCode};
use crate::identity::{AgentId, RootScope, SkillName, UNIVERSAL_ROOT_RELATIVE};
use crate::install_targets;
use crate::ops_install::folder_the_cli_takes_for;
use crate::ports::{FileKind, OpContext, Runtime};

/// The `npx` package an [`InstallMethod`] shells out to, or `None` for
/// `Copy` (which never calls `npx`). A plain lookup rather than an
/// `unreachable!` arm, so a caller that mismatches method and code path
/// gets a typed error instead of a panic.
fn cli_package(method: InstallMethod) -> Option<&'static str> {
    match method {
        InstallMethod::Dotagents => Some("@sentry/dotagents"),
        InstallMethod::SkillsSh => Some(crate::skills_cli_agents::SKILLS_CLI_PACKAGE),
        InstallMethod::Copy => None,
    }
}

/// Builds the argv `install_via_cli` hands the spawner, and the process cwd
/// to run it in - ported from the desktop's own builders: skills.sh from
/// `skill_install_plan.rs`'s `skills_sh_universal_add_args` (`npx skills add
/// <source> --yes --global [--skill <n>] --agent <id>... [--copy]`, one
/// `--agent` per requested harness in the CLI's own spelling, `universal`
/// when none is named; `skills@1.12.2` has no
/// `--cwd` flag, so a project scope runs the process itself with its cwd set
/// to the project path instead - PR #101's fix, ported here), and dotagents
/// from `skill_add.rs`'s `add_via_dotagents` (`npx -y @sentry/dotagents
/// [--project] add <source> [--name <n>]`, also with the process cwd set to
/// the project path for a project scope).
pub(crate) fn cli_args_and_cwd(
    method: InstallMethod,
    source: &str,
    skills: &[SkillName],
    scope: &RootScope,
    harnesses: &[AgentId],
    link_mode: InstallLinkMode,
) -> (Vec<String>, Option<PathBuf>) {
    match method {
        InstallMethod::SkillsSh => {
            let mut args = vec![
                crate::skills_cli_agents::SKILLS_CLI_PACKAGE.to_string(),
                "add".to_string(),
                source.to_string(),
                "--yes".to_string(),
            ];
            let cwd = match scope {
                RootScope::Global => {
                    args.push("--global".to_string());
                    None
                }
                RootScope::Project(project) => Some(project.0.clone()),
            };
            for skill in skills {
                args.push("--skill".to_string());
                args.push(skill.0.clone());
            }
            for harness in install_targets::requested_harnesses(harnesses) {
                args.push("--agent".to_string());
                args.push(install_targets::cli_agent_id(&harness).to_string());
            }
            if link_mode == InstallLinkMode::Copy {
                args.push("--copy".to_string());
            }
            if let ([skill], true) = (skills, may_be_a_website(source)) {
                args.push("--rename".to_string());
                args.push(crate::ops_remove::cli_sanitize_name(&skill.0));
            }
            (args, cwd)
        }
        InstallMethod::Dotagents => {
            let mut args = vec!["-y".to_string(), "@sentry/dotagents".to_string()];
            let cwd = match scope {
                RootScope::Global => None,
                RootScope::Project(project) => {
                    args.push("--project".to_string());
                    Some(project.0.clone())
                }
            };
            args.push("add".to_string());
            args.push(source.to_string());
            for skill in skills {
                args.push("--name".to_string());
                args.push(skill.0.clone());
            }
            (args, cwd)
        }
        InstallMethod::Copy => (Vec::new(), None),
    }
}

/// Whether the skills CLI can read `source` as a website with its own skill index. The index can
/// list `code-review` for a skill whose `SKILL.md` says `name: review`: the CLI finds it under
/// both names and writes the folder `code-review`, which nothing checked or backed up. `--rename`
/// makes it write the folder that was asked for. The CLI takes that flag for one skill only, so
/// such a source gets one call per skill.
///
/// Every web address counts as a website unless it plainly is a git address. A wrong yes costs a
/// call per skill and can change the name inside the skill's `SKILL.md`; a wrong no can replace a
/// skill of the user.
pub(crate) fn may_be_a_website(source: &str) -> bool {
    // The CLI drops `github:` and reads the rest as a source of its own.
    let source = source.trim_start_matches("github:");
    match source.split_once("://") {
        Some(("http" | "https", address)) => !is_plainly_a_git_address(address),
        _ => source.contains('.') && !source.starts_with('.') && !source.contains('/'),
    }
}

/// Whether `address`, without its `https://`, has a shape that the skills CLI always clones.
fn is_plainly_a_git_address(address: &str) -> bool {
    let page = address.split('#').next().unwrap_or(address);
    let path = page.split('?').next().unwrap_or(page);
    let mut parts = path.trim_end_matches('/').split('/');
    let host = parts.next().unwrap_or_default();
    let parts: Vec<&str> = parts.collect();
    // `..` and `\` can lead back to the website's root.
    let plain = |part: &&str| {
        let known = |c: char| c.is_ascii_alphanumeric() || "-_.~%".contains(c);
        let dots = part.starts_with('.') || part.to_ascii_lowercase().starts_with("%2e");
        !part.is_empty() && !dots && part.chars().all(known)
    };
    if host.is_empty() || parts.is_empty() || !parts.iter().all(plain) {
        return false;
    }
    let at = |name: &str| parts.iter().position(|part| *part == name);
    let dash = at("-").unwrap_or(parts.len());
    match host.trim_start_matches("www.") {
        "github.com" => parts.len() > 1,
        "gitlab.com" => dash > 1,
        _ => {
            let azure = at("_git").is_some_and(|git| git + 1 < parts.len());
            let gitlab = dash > 0 && parts.get(dash + 1) == Some(&"tree") && dash + 2 < parts.len();
            let suffix = page.strip_suffix(".git").is_some() && !address.ends_with('#');
            azure || gitlab || (suffix && page == path)
        }
    }
}

/// A project scope becomes the spawned process's cwd (`cli_args_and_cwd`),
/// so a missing or non-directory project path must fail before the spawn,
/// with a message that names it - otherwise it surfaces later as an opaque
/// "npx: no such file or directory" from the shell itself. Called from
/// `ops_install::install` before `ensure_dir_all` runs: that call's own
/// `mkdir -p` on `<project>/.agents/skills` would otherwise silently create
/// a missing project directory as a side effect, masking the very fault
/// this check exists to catch.
pub(crate) fn validate_cli_project_path(
    rt: &Runtime,
    req: &InstallRequest,
) -> Result<(), CoreError> {
    if cli_package(req.method).is_none() {
        return Ok(());
    }
    let RootScope::Project(project) = &req.scope else {
        return Ok(());
    };
    let is_dir = rt
        .ports
        .fs
        .canonicalize(&project.0)
        .ok()
        .and_then(|resolved| rt.ports.fs.symlink_metadata(&resolved).ok())
        .is_some_and(|facts| facts.kind == FileKind::Dir);
    if !is_dir {
        return Err(CoreError::new(
            ErrorCode::InvalidRequest,
            format!(
                "the project path does not exist or is not a directory: {}",
                project.0.display()
            ),
        )
        .at(&project.0));
    }
    Ok(())
}

/// One skill a CLI install writes: its name, and the folder the CLI must
/// create for it.
pub(crate) struct CliTarget<'a> {
    pub(crate) skill: &'a SkillName,
    pub(crate) destination: &'a Path,
}

/// `Dotagents`/`SkillsSh`: runs `req.method`'s argv (see
/// [`cli_args_and_cwd`]) through the process-spawner port and checks the
/// destination now exists. The CLI writes its own files directly - see
/// `ops_install`'s module doc for why this op does not stage-and-swap them.
/// `harnesses` is the plan's served set, not `req.harnesses`: a harness the
/// plan skipped must not reach the CLI, or the CLI would make its folder.
pub(crate) fn install_via_cli(
    rt: &Runtime,
    ctx: &OpContext,
    req: &InstallRequest,
    harnesses: &[AgentId],
    destination: &Path,
) -> Result<(), CoreError> {
    let target = CliTarget {
        skill: &req.skill,
        destination,
    };
    install_via_cli_batch(rt, ctx, req, std::slice::from_ref(&target), harnesses)?.remove(0)
}

/// [`install_via_cli`] for several skills of one `req.source` in one CLI
/// call (`--skill a --skill b`), so the source is fetched once (#687). The
/// outer error is a failed call, which fails every target; each inner
/// result is one target's own destination check, in `targets` order. Only
/// `SkillsSh` takes more than one target: dotagents `add` names one skill.
pub(crate) fn install_via_cli_batch(
    rt: &Runtime,
    ctx: &OpContext,
    req: &InstallRequest,
    targets: &[CliTarget<'_>],
    harnesses: &[AgentId],
) -> Result<Vec<Result<(), CoreError>>, CoreError> {
    let Some(source) = req.source.as_deref() else {
        return Err(CoreError::new(
            ErrorCode::InvalidRequest,
            "a dotagents/skills.sh install needs a source",
        ));
    };
    if cli_package(req.method).is_none() {
        return Err(CoreError::new(
            ErrorCode::InvalidRequest,
            "install_via_cli is never called for Copy",
        ));
    }
    if targets.len() != 1 && req.method != InstallMethod::SkillsSh {
        return Err(CoreError::new(
            ErrorCode::InvalidRequest,
            "only a skills.sh install takes several skills in one call",
        ));
    }
    let spawner = rt.ports.spawner.as_ref().ok_or_else(|| {
        CoreError::new(
            ErrorCode::Unsupported,
            "this host build has no process spawner; dotagents/skills.sh installs are not available",
        )
    })?;
    let skills: Vec<SkillName> = targets.iter().map(|t| t.skill.clone()).collect();
    let (args, cwd) = cli_args_and_cwd(
        req.method,
        source,
        &skills,
        &req.scope,
        harnesses,
        req.link_mode,
    );
    // For a project-scope install, a skill's home fallback is where a
    // `--cwd`-less `npx skills add` (this op's own former bug, or a spawner
    // that quietly drops `cwd`) would land it instead of the project -
    // recorded before the spawn so the destination-missing check below can
    // tell "landed at the fallback" from "just failed".
    let fallbacks: Vec<Option<(PathBuf, bool)>> = targets
        .iter()
        .map(|target| match &req.scope {
            RootScope::Project(_) => {
                let path = rt
                    .scope
                    .home
                    .lexical
                    .join(UNIVERSAL_ROOT_RELATIVE)
                    .join(&target.skill.0);
                let existed = rt.ports.fs.symlink_metadata(&path).is_ok();
                Some((path, existed))
            }
            RootScope::Global => None,
        })
        .collect();
    let spec = crate::skills_cli_agents::owner_tool_process(rt, args, cwd);
    let output = spawner.run(&spec, ctx.cancel.as_ref())?;
    // skills prints one of these codes, on stdout, when access is denied or
    // the repository does not exist.
    let no_access = ["[SKILLS_GIT_AUTH_FAILED]", "[SKILLS_GIT_SAML_SSO_BLOCKED]"];
    if output.status != Some(0) && no_access.iter().any(|code| output.stdout.contains(code)) {
        let repo = source.split_once('#').map_or(source, |(repo, _)| repo);
        return Err(CoreError::new(
            ErrorCode::ExecutionFailed,
            crate::install_tools::no_access(repo),
        ));
    }
    if output.status != Some(0) && output.stdout.contains("[SKILLS_RENAME_MULTIPLE_SKILLS]") {
        return Err(CoreError::new(
            ErrorCode::InvalidRequest,
            format!(
                "The website has more than one skill for the name \"{}\", so nothing was installed. Use the skill's name in the website's own list.",
                req.skill.0
            ),
        ));
    }
    if output.timed_out || output.status != Some(0) {
        return Err(crate::ops_update::cli_failure(
            if req.method == InstallMethod::SkillsSh {
                "skills add"
            } else {
                "dotagents add"
            },
            &output,
        ));
    }
    Ok(targets
        .iter()
        .zip(&fallbacks)
        .map(|(target, fallback)| check_destination(rt, req.method, target, fallback.as_ref()))
        .collect())
}

/// After a successful CLI call: the destination exists, or the folder that the skills CLI
/// named after the pack's own spelling of the skill, or an error that says whether the CLI put
/// the skill in the home instead of the project.
fn check_destination(
    rt: &Runtime,
    method: InstallMethod,
    target: &CliTarget<'_>,
    fallback: Option<&(PathBuf, bool)>,
) -> Result<(), CoreError> {
    let fs = rt.ports.fs.as_ref();
    let destination = target.destination;
    let planned = [destination.to_path_buf()];
    if fs.symlink_metadata(destination).is_ok()
        || (method == InstallMethod::SkillsSh
            && folder_the_cli_takes_for(fs, &planned, target.skill)?.is_some())
    {
        return Ok(());
    }
    if let Some((fallback, existed_before)) = fallback {
        if !existed_before && rt.ports.fs.symlink_metadata(fallback).is_ok() {
            return Err(CoreError::new(
                ErrorCode::Io,
                format!(
                    "the CLI installed to {} instead of the project",
                    fallback.display()
                ),
            )
            .at(destination));
        }
    }
    Err(CoreError::new(
        ErrorCode::Io,
        "the CLI did not create the expected destination",
    )
    .at(destination))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::identity::ProjectRef;

    /// `cli_args_and_cwd_matches_the_fixed_desktop_builders_or_names_the_drifted_argv`
    /// (R5): table test over {global, project} x {`SkillsSh`, `Dotagents`} x
    /// {no harnesses, Claude Code harness} - nothing else in this crate
    /// references `cli_args_and_cwd`, so a drift from the desktop's own
    /// builders (`skill_install_plan.rs:36-62` for skills.sh,
    /// `skill_add.rs:391-399` for dotagents) would otherwise go unnoticed
    /// until a real `npx` call failed. Named "fixed" rather than "verbatim":
    /// the desktop's own skills.sh builder still emits a nonexistent `--cwd`
    /// flag (see PR #101 / `fix/project-install-runs-in-project-dir`), so
    /// this table pins the corrected argv, not the desktop's as-is one.
    #[test]
    fn cli_args_and_cwd_matches_the_fixed_desktop_builders_or_names_the_drifted_argv() {
        let skill = SkillName("alpha".to_string());
        let none: Vec<AgentId> = Vec::new();
        let claude_code = vec![
            AgentId::from(install_targets::UNIVERSAL_TARGET),
            AgentId::from(AgentId::CLAUDE_CODE),
        ];
        let every_harness: Vec<AgentId> = [
            AgentId::CLAUDE_CODE,
            AgentId::CODEX,
            AgentId::OPEN_CODE,
            AgentId::CURSOR,
            AgentId::PI,
            AgentId::GROK_BUILD,
        ]
        .into_iter()
        .map(AgentId::from)
        .collect();
        let project = RootScope::Project(ProjectRef(PathBuf::from("/proj")));

        // R5's own drift check, not a domain type anything else needs -
        // named here purely to satisfy clippy's `type_complexity`.
        type Case<'a> = (
            &'a str,
            InstallMethod,
            &'a RootScope,
            &'a [AgentId],
            InstallLinkMode,
            Vec<&'a str>,
            Option<PathBuf>,
        );
        let cases: Vec<Case> = vec![
            (
                "skills.sh global, no harnesses",
                InstallMethod::SkillsSh,
                &RootScope::Global,
                &none,
                InstallLinkMode::Link,
                vec![
                    crate::skills_cli_agents::SKILLS_CLI_PACKAGE,
                    "add",
                    "src",
                    "--yes",
                    "--global",
                    "--skill",
                    "alpha",
                    "--agent",
                    "universal",
                ],
                None,
            ),
            (
                "skills.sh global, claude code",
                InstallMethod::SkillsSh,
                &RootScope::Global,
                &claude_code,
                InstallLinkMode::Link,
                vec![
                    crate::skills_cli_agents::SKILLS_CLI_PACKAGE,
                    "add",
                    "src",
                    "--yes",
                    "--global",
                    "--skill",
                    "alpha",
                    "--agent",
                    "universal",
                    "--agent",
                    "claude-code",
                ],
                None,
            ),
            (
                "skills.sh project, no harnesses",
                InstallMethod::SkillsSh,
                &project,
                &none,
                InstallLinkMode::Link,
                vec![
                    crate::skills_cli_agents::SKILLS_CLI_PACKAGE,
                    "add",
                    "src",
                    "--yes",
                    "--skill",
                    "alpha",
                    "--agent",
                    "universal",
                ],
                Some(PathBuf::from("/proj")),
            ),
            (
                "skills.sh project, claude code",
                InstallMethod::SkillsSh,
                &project,
                &claude_code,
                InstallLinkMode::Link,
                vec![
                    crate::skills_cli_agents::SKILLS_CLI_PACKAGE,
                    "add",
                    "src",
                    "--yes",
                    "--skill",
                    "alpha",
                    "--agent",
                    "universal",
                    "--agent",
                    "claude-code",
                ],
                Some(PathBuf::from("/proj")),
            ),
            (
                "skills.sh global, every harness, link",
                InstallMethod::SkillsSh,
                &RootScope::Global,
                &every_harness,
                InstallLinkMode::Link,
                vec![
                    crate::skills_cli_agents::SKILLS_CLI_PACKAGE,
                    "add",
                    "src",
                    "--yes",
                    "--global",
                    "--skill",
                    "alpha",
                    "--agent",
                    "claude-code",
                    "--agent",
                    "codex",
                    "--agent",
                    "opencode",
                    "--agent",
                    "cursor",
                    "--agent",
                    "pi",
                    "--agent",
                    "grok",
                ],
                None,
            ),
            (
                "skills.sh project, universal and claude code, copy",
                InstallMethod::SkillsSh,
                &project,
                &claude_code,
                InstallLinkMode::Copy,
                vec![
                    crate::skills_cli_agents::SKILLS_CLI_PACKAGE,
                    "add",
                    "src",
                    "--yes",
                    "--skill",
                    "alpha",
                    "--agent",
                    "universal",
                    "--agent",
                    "claude-code",
                    "--copy",
                ],
                Some(PathBuf::from("/proj")),
            ),
            (
                "dotagents global, claude code, copy asked",
                InstallMethod::Dotagents,
                &RootScope::Global,
                &claude_code,
                InstallLinkMode::Copy,
                vec!["-y", "@sentry/dotagents", "add", "src", "--name", "alpha"],
                None,
            ),
            (
                "dotagents global, no harnesses",
                InstallMethod::Dotagents,
                &RootScope::Global,
                &none,
                InstallLinkMode::Link,
                vec!["-y", "@sentry/dotagents", "add", "src", "--name", "alpha"],
                None,
            ),
            (
                "dotagents global, claude code",
                InstallMethod::Dotagents,
                &RootScope::Global,
                &claude_code,
                InstallLinkMode::Link,
                vec!["-y", "@sentry/dotagents", "add", "src", "--name", "alpha"],
                None,
            ),
            (
                "dotagents project, no harnesses",
                InstallMethod::Dotagents,
                &project,
                &none,
                InstallLinkMode::Link,
                vec![
                    "-y",
                    "@sentry/dotagents",
                    "--project",
                    "add",
                    "src",
                    "--name",
                    "alpha",
                ],
                Some(PathBuf::from("/proj")),
            ),
            (
                "dotagents project, claude code",
                InstallMethod::Dotagents,
                &project,
                &claude_code,
                InstallLinkMode::Link,
                vec![
                    "-y",
                    "@sentry/dotagents",
                    "--project",
                    "add",
                    "src",
                    "--name",
                    "alpha",
                ],
                Some(PathBuf::from("/proj")),
            ),
        ];

        for (label, method, scope, harnesses, link_mode, expected_args, expected_cwd) in cases {
            let (args, cwd) = cli_args_and_cwd(
                method,
                "src",
                std::slice::from_ref(&skill),
                scope,
                harnesses,
                link_mode,
            );
            let expected_args: Vec<String> = expected_args.into_iter().map(String::from).collect();
            assert_eq!(args, expected_args, "{label}: argv");
            assert_eq!(cwd, expected_cwd, "{label}: cwd");
        }
    }
}
