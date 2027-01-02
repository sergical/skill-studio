#![forbid(unsafe_code)]
// The CLI's job is printing the result envelope and human tables to stdout
// and errors to stderr; that is its whole output surface.
#![allow(clippy::print_stdout, clippy::print_stderr)]
// unwrap/expect are fine in test code; production code must use ?
// or an explicit error.
#![cfg_attr(test, allow(clippy::unwrap_used, clippy::expect_used))]

//! `skill-studio`: the Skill Studio command line.
//!
//! A thin adapter over `skill-studio-core`: it builds a `RuntimeScope` and a
//! `Ports` from flags and the environment, calls one core operation, and
//! prints the `ResultEnvelope` (as JSON) or a short human table. It holds no
//! policy of its own; every rule (issue derivation, capability facts, exit
//! statuses) lives in the core.

// std's print macros panic when the write fails. Rust ignores SIGPIPE, so
// `skill-studio scan | head` panicked, and sent a crash report, once `head`
// closed the pipe. These four replace std's for the whole crate and write
// through `output::print_to`, which exits like other Unix tools on a closed
// pipe. They come before the `mod` lines so every module uses them.
macro_rules! print {
    ($($arg:tt)*) => {
        $crate::output::print_to($crate::output::Stream::Stdout, format_args!($($arg)*))
    };
}
macro_rules! println {
    () => { print!("\n") };
    ($($arg:tt)*) => { print!("{}\n", format_args!($($arg)*)) };
}
macro_rules! eprint {
    ($($arg:tt)*) => {
        $crate::output::print_to($crate::output::Stream::Stderr, format_args!($($arg)*))
    };
}
macro_rules! eprintln {
    () => { eprint!("\n") };
    ($($arg:tt)*) => { eprint!("{}\n", format_args!($($arg)*)) };
}

mod doctor_text;
mod eval;
mod findings_text;
mod help;
mod lists_text;
mod machine_text;
mod output;
mod receipts_text;
mod scope;
mod show_text;
mod status_text;
mod text;

use std::ffi::OsString;
use std::path::PathBuf;
use std::process::ExitCode;
use std::sync::Arc;

use clap::{CommandFactory, FromArgMatches, Parser, Subcommand};
use skill_studio_core::agent::agent_answer::{agent_answer, fold_error_path, AnswerScope};
use skill_studio_core::agent::agent_writes::{
    self, is_shared_folder_copy, AgentWriteRequest, SetModeRequest, SkillMode,
};
use skill_studio_core::agent::check_updates::{CheckUpdatesRequest, SkillCount};
use skill_studio_core::agent::copy_ref::{copy_ref, looks_like_copy_ref, resolve_copy};
use skill_studio_core::agent::export_pack::{export_pack, ExportPackRequest};
use skill_studio_core::agent::extras_list::ExtrasListRequest;
use skill_studio_core::agent::history::HistoryRequest;
use skill_studio_core::agent::install_skills::{self, InstallSkillsRequest};
use skill_studio_core::agent::packs::PacksRequest;
use skill_studio_core::agent::skill_facts::SkillStatus;
use skill_studio_core::agent::skill_lists::SkillListsRequest;
use skill_studio_core::agent::skill_writes::{
    self, FixRequest, SetReviewRequest, SplitSkillsRequest,
};
use skill_studio_core::agent::skills_list::{ModeFilter, SkillsRequest, SkillsSort};
use skill_studio_core::agent::update_skills::{self, UpdateSkillsRequest};
use skill_studio_core::agent::usage::{UsageBy, UsageRequest};
use skill_studio_core::agent::writes::{
    self, undo_handle, RemovePackRequest, RemoveSkillsRequest, SkillsWriteRequest, UndoRequest,
    WriteAnswer, WriteOptions,
};
use skill_studio_core::agent::{AnswerDetail, AnswerMeta, AnswerPayload};
use skill_studio_core::answers;
use skill_studio_core::dry_run::run_write;
use skill_studio_core::dto::{
    CapabilitiesRequest, CopyStatus, HarnessesRequest, InstallFile, InstallLinkMode, InstallMethod,
    InstallPreferencesRequest, Inventory, ListEventsRequest, RepairApplyMode, RepairApplyRequest,
    RepairPreviewRequest, RestoreRequest, ScanRequest, UnparkRequest,
};
use skill_studio_core::frontmatter::InvocationPolicy;
use skill_studio_core::harness::HarnessCatalog;
use skill_studio_core::health::{self, Outcome, TimingRow};
use skill_studio_core::identity::{
    AgentId, CorrelationId, DeploymentId, EventId, ProjectRef, RootScope, SkillName,
};
use skill_studio_core::ops::{self, Operation, ResultEnvelope};
use skill_studio_core::ports::{OpContext, Runtime};
use skill_studio_core::snapshot::SnapshotCell;
use skill_studio_core::view::ViewRequest;
use skill_studio_core::CoreError;
use skill_studio_host::read_through_lease::{DryRunLeases, ReadThroughLeases, BUSY_READ_NOTE};

use crate::scope::ScopeArgs;

/// The rollup window `run_health` folds `timing.jsonl` over, matching the
/// Settings "Command health" card and unit 6.5's ticket.
const HEALTH_WINDOW: std::time::Duration = std::time::Duration::from_hours(168);

/// The version clap prints for `--version`: the crate version and the build
/// commit, `SKILL_STUDIO_COMMIT` from `build.rs` ("dev" outside a release
/// build), on one line.
const VERSION: &str = concat!(
    env!("CARGO_PKG_VERSION"),
    " (",
    env!("SKILL_STUDIO_COMMIT"),
    ")"
);

/// `--method` for `add`: the wire-level `InstallMethod`, spelled the way a
/// flag reads (`skills-sh`, not `skills_sh`).
#[derive(Clone, Copy, clap::ValueEnum)]
enum AddMethod {
    Copy,
    Dotagents,
    #[value(name = "skills-sh")]
    SkillsSh,
}

impl From<AddMethod> for InstallMethod {
    fn from(method: AddMethod) -> Self {
        match method {
            AddMethod::Copy => InstallMethod::Copy,
            AddMethod::Dotagents => InstallMethod::Dotagents,
            AddMethod::SkillsSh => InstallMethod::SkillsSh,
        }
    }
}

#[derive(Clone, Copy, clap::ValueEnum)]
enum JsonFormat {
    Compact,
    Full,
}

#[derive(Parser)]
#[command(
    name = "skill-studio",
    about = "Tidy up your agent skills: find broken, duplicate and unused skills, and clear them out safely, with undo.",
    version = VERSION
)]
struct Cli {
    /// Print how long each step took, to stderr.
    #[arg(long, global = true)]
    time: bool,
    #[command(subcommand)]
    command: Command,
}

/// The end of `split --help`: who keeps a skill through another folder.
fn folders_also_read() -> String {
    let rows = skill_studio_core::harness::BUILTIN_HARNESSES.iter();
    let lines = rows.filter_map(|row| {
        let owners = row.reads_folders_of().join(", ");
        (!owners.is_empty()).then(|| format!("\n  {:<12}{owners}", row.agent.cli_name()))
    });
    format!(
        "Agents that also read another one's folder:{}",
        lines.collect::<String>()
    )
}

// `help.rs` sorts the commands into the groups that `--help` prints. The first
// paragraph of each is its line there; `hide = true` keeps a command out.
#[derive(Subcommand)]
enum Command {
    /// Show what needs you. `skill-studio` alone does the same.
    ///
    /// Counts broken and unused skills the way `diagnose` and `usage` do.
    /// Reads this Mac only: run `outdated` to ask GitHub about updates.
    Status {
        #[command(flatten)]
        scope: ScopeArgs,
        /// With compact --json: continue a cut list from page.next.
        #[arg(long, requires = "json")]
        cursor: Option<String>,
        #[command(flatten)]
        format: FormatArgs,
    },
    /// Prepare a Claude Code comparison of a skill, and keep its scores.
    ///
    /// --prepare makes a new plugin folder and prints the commands to run,
    /// a rough cost and the cap. --save keeps the scores once you ran them.
    /// --result reads any report without saving it. None of these starts a run.
    Eval(eval::Args),
    /// Show everything about one skill.
    ///
    /// Its uses, copies, problems, the skills it mentions and its last
    /// changes, each with the command that undoes it. Writes nothing.
    Show {
        /// Skill to show.
        skill: String,
        #[command(flatten)]
        scope: ScopeArgs,
        #[command(flatten)]
        answer: AnswerArgs,
    },
    /// Show or set who picks a skill: you (manual) or also the agent (auto).
    Invocation {
        #[command(flatten)]
        scope: ScopeArgs,
        /// Only this skill, with every copy. With --manual or --auto and
        /// compact --json, one or more.
        #[arg(value_name = "SKILL")]
        skills: Vec<String>,
        /// Set every copy to manual: agents use the skill only when you ask.
        #[arg(long, conflicts_with = "auto", requires = "skills")]
        manual: bool,
        /// Set every copy to auto: agents can also pick the skill themselves.
        #[arg(long, requires = "skills")]
        auto: bool,
        /// Only list skills that agents read in different modes.
        #[arg(long, conflicts_with_all = ["skills", "manual", "auto"])]
        mismatches: bool,
        #[command(flatten)]
        view: ViewArgs,
        #[command(flatten)]
        write: WriteArgs,
    },
    /// List installed skills with their source and number of copies.
    ///
    /// Shows 10 skills; --limit shows more. Name a skill to see where each of
    /// its copies is, with its ref.
    ///
    /// Covers skill folders on this Mac. Skill Studio does not ask MCP servers for the skills they serve.
    Scan {
        /// Only show these skills. With compact --json, only with --conflicts.
        #[arg(value_name = "SKILL")]
        skills: Vec<String>,
        /// Only show skills from this owner/repo, plugin@marketplace, or manual.
        #[arg(long)]
        source: Option<String>,
        /// Only show skills in ~/.agents/skills. Not with compact --json.
        #[arg(long, value_parser = ["library"])]
        root: Option<String>,
        /// Only show agent copies with this status against the library copy:
        /// link, same, differs or stale (older than the last update). Not
        /// with compact --json.
        #[arg(long, value_parser = parse_copy_status)]
        copy_status: Option<CopyStatus>,
        #[command(flatten)]
        filter: SkillsFilterArgs,
        #[command(flatten)]
        scope: ScopeArgs,
        /// Include per-phase timings.
        #[arg(long, hide = true)]
        timings: bool,
        #[command(flatten)]
        answer: AnswerArgs,
    },
    /// Find broken skills and say what is wrong with each.
    Diagnose {
        #[command(flatten)]
        scope: ScopeArgs,
        /// Only check these skills.
        #[arg(value_name = "SKILL")]
        skills: Vec<String>,
        /// Include per-phase timings.
        #[arg(long, hide = true)]
        timings: bool,
        #[command(flatten)]
        view: ViewArgs,
        /// Print the result as JSON.
        #[arg(long)]
        json: bool,
    },
    /// Find skills whose copies differ.
    Conflicts {
        /// Only this skill, with the copies of each version.
        skill: Option<String>,
        #[command(flatten)]
        scope: ScopeArgs,
        #[command(flatten)]
        view: ViewArgs,
        /// Print the result as JSON.
        #[arg(long)]
        json: bool,
    },
    /// Set or clear review dates, or list the overdue skills.
    Review {
        #[command(subcommand)]
        action: ReviewCommand,
    },
    /// Show your shared skills with their source, uses, modes and copies.
    ///
    /// Covers skill folders on this Mac. Skill Studio does not ask MCP servers for the skills they serve.
    Library {
        /// Include skills outside ~/.agents/skills.
        #[arg(long)]
        all: bool,
        /// Only show this owner/repo, plugin@marketplace, or manual.
        #[arg(long)]
        source: Option<String>,
        /// Only show these skills.
        #[arg(value_name = "SKILL")]
        skills: Vec<String>,
        /// Only show rows with this agent copy status: link, same, old, changed.
        #[arg(long, value_parser = parse_library_copy_status)]
        copy_status: Option<skill_studio_core::library::LibraryCopyStatus>,

        #[command(flatten)]
        scope: ScopeArgs,
        /// How many days back to count uses, 30 at most.
        #[arg(long, default_value_t = skill_studio_host::DEFAULT_USAGE_DAYS)]
        days: u32,
        /// Count uses from this date (YYYY-MM-DD or RFC 3339), 30 days ago at the earliest.
        #[arg(long, value_parser = skill_studio_host::parse_usage_time)]
        since: Option<chrono::DateTime<chrono::Utc>>,
        /// Count uses before this date (YYYY-MM-DD or RFC 3339).
        #[arg(long, value_parser = skill_studio_host::parse_usage_time)]
        until: Option<chrono::DateTime<chrono::Utc>>,
        /// Order rows by name or uses.
        #[arg(long, value_parser = ["name", "uses"])]
        sort: Option<String>,
        /// Show only the N most used skills.
        #[arg(long)]
        top: Option<usize>,
        /// Only show rows that this agent reads in this mode: AGENT=manual
        /// or AGENT=auto. Repeat for more than one agent.
        #[arg(long = "mode", value_name = "AGENT=MODE", value_parser = parse_agent_mode)]
        modes: Vec<(String, skill_studio_core::ops_invocation::InvocationMode)>,
        #[command(flatten)]
        view: ViewArgs,
        /// Print the result as JSON.
        #[arg(long)]
        json: bool,
    },
    /// Make a skill yours to edit, and still pull its updates.
    #[command(args_conflicts_with_subcommands = true, subcommand_negates_reqs = true)]
    Fork {
        /// Installed skill in the global shared folder.
        #[arg(required = true)]
        skill: Option<String>,
        /// For a skill you wrote or copied: the repo to take updates from.
        ///
        /// OWNER/REPO/FOLDER or a GitHub folder link. Leave out the folder when
        /// the skill has the same name there. Add #BRANCH to follow a branch, or
        /// #COMMIT for the version you copied. Your text stays as it is.
        #[arg(long, value_name = "REPO")]
        from: Option<String>,
        #[command(subcommand)]
        action: Option<ForkCommand>,
        #[command(flatten)]
        scope: ScopeArgs,
        /// Print the result as JSON.
        #[arg(long)]
        json: bool,
    },
    /// Manage all skills from one source together.
    Pack {
        #[command(subcommand)]
        action: PackCommand,
    },
    /// List or drop interrupted changes that block new ones.
    Recovery {
        #[command(subcommand)]
        action: RecoveryCommand,
    },
    /// Show which skills your agents used, and which they did not.
    ///
    /// Uses = loads in the window, once per session; a sub-agent log is its own session; resumed or forked session copies and names no longer in the library do not count.
    ///
    /// Covers skill folders on this Mac. Skill Studio does not ask MCP servers for the skills they serve.
    Usage {
        #[command(flatten)]
        scope: ScopeArgs,
        #[command(flatten)]
        filter: UsageArgs,
        #[command(flatten)]
        answer: AnswerArgs,
    },
    /// Turn skills off for all agents, until you unpark them.
    Park {
        #[command(flatten)]
        scope: ScopeArgs,
        #[command(flatten)]
        target: BatchTargets,
        #[command(flatten)]
        write: WriteArgs,
    },
    #[allow(clippy::doc_markdown)] // Backticks would show in --help.
    /// Turn a skill off for one agent.
    ///
    /// Repo skills stay in place. Claude Code, OpenCode and pi use repo settings.
    /// Codex uses the skill's path. Grok Build's own copy can be parked.
    TurnOff {
        #[command(flatten)]
        scope: ScopeArgs,
        #[command(flatten)]
        target: BatchTargets,
        #[arg(help = "Change only this repo. For a global skill: Claude Code or OpenCode.")]
        #[arg(long, value_parser = scope::project_folder())]
        project_path: Option<PathBuf>,
        /// Agent id, for example claude-code.
        #[arg(long, value_parser = agent_arg)]
        agent: String,
        /// Show what would change, without changing it.
        #[arg(long)]
        dry_run: bool,
        /// Confirm a shared settings change after reviewing --dry-run.
        #[arg(long)]
        confirm: bool,
        #[command(flatten)]
        format: FormatArgs,
    },
    /// Turn a skill on again for one agent.
    ///
    /// Reverses `turn-off`: takes the entry out of the agent's settings, or
    /// puts back the copy parked from the agent's own folder.
    TurnOn {
        #[command(flatten)]
        scope: ScopeArgs,
        #[command(flatten)]
        target: BatchTargets,
        #[arg(help = "Change only this repo. For a global skill: Claude Code or OpenCode.")]
        #[arg(long, value_parser = scope::project_folder())]
        project_path: Option<PathBuf>,
        /// Agent id, for example claude-code.
        #[arg(long, value_parser = agent_arg)]
        agent: String,
        /// Confirm a repo change when Git tracks the setting or cannot tell.
        #[arg(long)]
        confirm: bool,
        #[command(flatten)]
        write: WriteArgs,
    },
    /// Turn parked skills on again.
    Unpark {
        #[command(flatten)]
        scope: ScopeArgs,
        #[command(flatten)]
        target: BatchTargets,
        #[command(flatten)]
        write: WriteArgs,
    },
    /// Remove a skill. Copies you made go to a recovery folder.
    Remove {
        #[command(flatten)]
        scope: ScopeArgs,
        #[command(flatten)]
        target: BatchTargets,
        /// With compact --json: which copy of a named skill, as `show --json`
        /// prints it, for example global or project:app.
        #[arg(
            long = "where",
            value_name = "PLACE",
            requires = "json",
            conflicts_with = "copy"
        )]
        place: Option<String>,
        #[command(flatten)]
        write: WriteArgs,
    },
    /// Repair a skill, and list what needs you.
    Fix {
        #[command(flatten)]
        scope: ScopeArgs,
        /// Skill to fix. With compact --json, one or more, or a copy's ref.
        #[arg(
            value_name = "SKILL",
            required_unless_present = "all",
            conflicts_with = "all"
        )]
        skills: Vec<String>,
        /// With compact --json: fix every skill that has a problem.
        #[arg(long, requires = "json")]
        all: bool,
        #[command(flatten)]
        write: WriteArgs,
    },
    /// Reverse everything your last command changed, or the change you name.
    ///
    /// To reverse one skill of a command that changed several, name its
    /// change, as printed by events. For a park, unpark or remove of several
    /// skills that reverses all of them, and restore reverses one.
    Undo {
        /// Change to reverse, as printed by the command that made it and by
        /// events. Leave it out for your last command.
        #[arg(value_name = "CHANGE")]
        event_id: Option<String>,
        #[command(flatten)]
        scope: ScopeArgs,
        /// Reverse it even if the files changed after it.
        #[arg(long)]
        force: bool,
        #[command(flatten)]
        write: WriteArgs,
    },
    /// List your past changes, newest first.
    Events {
        #[command(flatten)]
        scope: ScopeArgs,
        #[command(flatten)]
        filter: EventsArgs,
        #[command(flatten)]
        format: FormatArgs,
    },
    /// Reverse one recorded change, also when it is one of a group.
    ///
    /// When one command parked or unparked several skills, `undo` reverses all
    /// of them and this reverses one.
    Restore {
        #[command(flatten)]
        scope: ScopeArgs,
        /// Change to reverse, as printed by `events`.
        #[arg(long)]
        event_id: String,
        /// Reverse it even if the files changed after it.
        #[arg(long)]
        force: bool,
        #[command(flatten)]
        write: WriteArgs,
    },
    /// Install a skill for one or more agents.
    Add {
        #[command(flatten)]
        scope: ScopeArgs,
        /// Where the skill comes from: a repo such as owner/repo for
        /// skills-sh or dotagents, or a local folder for copy.
        source: String,
        /// How to install the skill.
        #[arg(long, value_enum, default_value_t = AddMethod::SkillsSh)]
        method: AddMethod,
        /// Install target. Repeat for more than one agent. Defaults to the shared Universal folder.
        #[arg(help = format!("Install target. Repeat for more than one. Choices: {}. Default: universal.", skill_studio_core::install_targets::INSTALL_TARGET_IDS.join(", ")))]
        #[arg(long = "agent", value_name = "AGENT", value_parser = agent_arg)]
        harnesses: Vec<String>,
        /// Put a real copy in each agent's folder, not a link to the shared
        /// copy.
        #[arg(long)]
        copy: bool,
        /// Install into this project instead of for your user account.
        // Not `--project`: `ScopeArgs` already flattens a repeatable
        // `--project` for discovery.
        #[arg(long, value_parser = scope::project_folder())]
        project_path: Option<PathBuf>,
        /// Folder name for the skill. Needed for skills-sh and dotagents: it
        /// is the skill's name in the repo. For copy, the default is the
        /// source folder's name.
        #[arg(long)]
        name: Option<String>,
        /// Trust a dotagents source you have not used before.
        #[arg(long)]
        trust: bool,
        /// Install from a source that is on the list of sources reported for
        /// malware.
        #[arg(long)]
        allow_reported_source: bool,
        #[command(flatten)]
        write: WriteArgs,
    },
    /// List skills that have an update.
    Outdated {
        #[command(flatten)]
        scope: ScopeArgs,
        /// Only check these skills.
        #[arg(value_name = "SKILL")]
        skills: Vec<String>,
        #[command(flatten)]
        answer: AnswerArgs,
    },
    /// Update skills from where they came from.
    ///
    /// Works for skills that skills.sh or dotagents installed. Skills with
    /// local edits are skipped. A skill from a source on the list of sources
    /// reported for malware is not updated. To get your files back, run
    /// the undo command that this prints.
    Update {
        /// Skills to update.
        #[arg(value_name = "SKILL", required_unless_present = "all")]
        names: Vec<String>,
        /// Update every skill that has a source.
        #[arg(long, conflicts_with = "names")]
        all: bool,
        /// Only the copies in this project.
        #[arg(long, value_parser = scope::project_folder())]
        project_path: Option<PathBuf>,
        /// Print the plan and change nothing.
        #[arg(long)]
        dry_run: bool,
        /// Also update skills with local edits. `undo` puts the edits back.
        #[arg(long)]
        overwrite_edits: bool,
        /// Also update skills from a source that is on the list of sources
        /// reported for malware.
        #[arg(long)]
        allow_reported_source: bool,
        #[command(flatten)]
        scope: ScopeArgs,
        #[command(flatten)]
        format: FormatArgs,
    },
    /// Start the MCP server so an agent can tidy your skills.
    Mcp,
    /// Show which skills need other skills, and which agents lack them.
    ///
    /// Covers skills that read, run or mention another one, and whether each
    /// link works for every agent that loads the skill. Writes nothing.
    Links {
        /// Only links from or to this skill.
        skill: Option<String>,
        /// Only this agent's view, for example `claude-code`.
        #[arg(long, value_parser = agent_arg)]
        agent: Option<String>,
        /// Only links that need or run a skill an agent cannot reach.
        #[arg(long)]
        missing: bool,
        /// Include unmatched text from skill instructions.
        #[arg(long)]
        unverified: bool,
        #[command(flatten)]
        scope: ScopeArgs,
        #[command(flatten)]
        view: ViewArgs,
        #[arg(long)]
        json: bool,
    },
    /// List the skills that a running local MCP server offers.
    ///
    /// Loads none of them.
    ServedSkills {
        /// Display name for this server.
        #[arg(long)]
        server: String,
        /// Direct HTTP address with a literal loopback IP.
        #[arg(long)]
        url: String,
        #[arg(long)]
        json: bool,
    },
    /// List your hooks, MCP servers and instruction files.
    ///
    /// Writes nothing.
    Extras {
        #[command(flatten)]
        scope: ScopeArgs,
        /// Show declarations for one agent (compact JSON only).
        #[arg(long, requires = "json", value_parser = agent_arg)]
        agent: Option<String>,
        #[command(flatten)]
        answer: AnswerArgs,
    },
    /// Show how much of each skill an agent sees: description, name or nothing.
    ///
    /// Writes nothing. Estimated from skill folders on this Mac and recorded sessions. Skill Studio does not ask MCP servers for the skills they serve.
    Listing {
        #[command(flatten)]
        scope: ScopeArgs,
        /// With compact --json: only this agent's list.
        #[arg(long, value_name = "AGENT", requires = "json", value_parser = AgentId::parse_harness)]
        agent: Option<AgentId>,
        #[command(flatten)]
        forecast: ForecastArgs,
        #[command(flatten)]
        answer: AnswerArgs,
    },
    /// Show how recent sessions used skills, and which they may have missed.
    ///
    /// Sums the sessions of each agent. With --json, also shows the recorded
    /// skill list, uses and possible misses of each session. Writes nothing.
    Sessions {
        #[command(flatten)]
        scope: ScopeArgs,
        #[command(flatten)]
        view: ViewArgs,
        /// Only this project's sessions. It must be in the scope.
        #[arg(long = "for-project")]
        for_project: Option<PathBuf>,
        /// Newest sessions to read per agent (default 100, at most 500).
        #[arg(long)]
        sessions: Option<usize>,
        /// Show local PR and Git push attempts and the skills used before each one.
        #[arg(long)]
        actions: bool,
        /// With --actions, include only calls made in the last N days (1 to 30).
        #[arg(long, requires = "actions", value_parser = clap::value_parser!(u32).range(1..=i64::from(skill_studio_core::skill_uses::HISTORY_DAYS)))]
        days: Option<u32>,
        #[arg(long)]
        json: bool,
    },
    /// Check your skills, your tools and the room for skill descriptions.
    ///
    /// Writes nothing. Estimated from skill folders on this Mac and recorded sessions. Skill Studio does not ask MCP servers for the skills they serve.
    Doctor {
        #[command(flatten)]
        scope: ScopeArgs,
        #[command(flatten)]
        view: ViewArgs,
        #[arg(long)]
        json: bool,
    },
    /// Turn crash reports, anonymized traces, usage counts and agent feedback on or off.
    Telemetry {
        #[command(subcommand)]
        action: TelemetryCommand,
    },
    /// Give each agent its own copy of a shared skill.
    ///
    /// Replaces the skill's folder in ~/.agents/skills with one copy per
    /// agent. Agents you do not name with --agent lose the skill, unless they
    /// have a copy of their own or read another agent's folder with one.
    #[command(after_help = folders_also_read())]
    Split {
        #[command(flatten)]
        scope: ScopeArgs,
        #[command(flatten)]
        target: BatchTargets,
        /// Agent that keeps the skill. Repeat for more than one. Not with
        /// compact --json, where each agent that reads the skill keeps it.
        #[arg(long = "agent", value_name = "AGENT", value_parser = agent_arg)]
        harnesses: Vec<String>,
        #[command(flatten)]
        write: WriteArgs,
    },
    /// Report harness capability facts.
    #[command(hide = true)]
    Capabilities {
        #[command(flatten)]
        scope: ScopeArgs,
        /// Restrict to these agents.
        #[arg(long = "agent", value_name = "AGENT", value_parser = agent_arg)]
        harnesses: Vec<String>,
        /// Also probe the machine (config presence, runner binary).
        #[arg(long)]
        observe: bool,
        /// Executables to look up on `PATH`.
        #[arg(long = "tool")]
        tools: Vec<String>,
        #[arg(long)]
        json: bool,
    },
    /// Detect first-class harnesses installed on this machine: `PATH`,
    /// version, install method, configured, and used evidence.
    #[command(hide = true)]
    Harnesses {
        #[command(flatten)]
        scope: ScopeArgs,
        #[arg(long)]
        json: bool,
    },
    /// Preview a frontmatter repair for one deployment, without writing.
    #[command(hide = true)]
    PreviewRepair {
        #[command(flatten)]
        scope: ScopeArgs,
        /// Copy to repair: its ref, as scan and show --json print it, or its
        /// full ID.
        #[arg(long = "ref", value_name = "REF")]
        copy: String,
        #[arg(long)]
        json: bool,
    },
    /// Apply a previously-previewed frontmatter repair.
    #[command(hide = true)]
    ApplyRepair {
        #[command(flatten)]
        scope: ScopeArgs,
        /// Preview envelope, as printed by `preview-repair --json` (its
        /// `.data` field).
        #[arg(long)]
        preview_json: PathBuf,
        #[arg(long)]
        json: bool,
    },
    /// Print the method and harnesses the next `add` pre-selects: the last
    /// install's saved preference, or the environment default when nothing
    /// has been saved for this scope yet.
    #[command(hide = true)]
    InstallPreferences {
        #[command(flatten)]
        scope: ScopeArgs,
        /// Project whose preference to read; omit for the scope home's.
        /// Named `--project-path` for the same reason `add`'s flag is:
        /// `ScopeArgs` already flattens a repeatable `--project`.
        #[arg(long, value_parser = scope::project_folder())]
        project_path: Option<PathBuf>,
        #[arg(long)]
        json: bool,
    },
    /// Prune the global quarantine cap without a `remove` call, via
    /// `ops::sweep_quarantine`. Global scope only - see that function's
    /// own doc.
    #[command(hide = true)]
    SweepQuarantine {
        #[command(flatten)]
        scope: ScopeArgs,
        #[arg(long)]
        json: bool,
    },
    /// Save a local report about a command that went wrong.
    ReportProblem {
        /// Correlation id of the result to report.
        correlation_id: String,
        /// Operation in that result, if available (for example, update).
        #[arg(long, value_parser = parse_wire_name::<Operation>)]
        operation: Option<Operation>,
        #[arg(long, value_parser = parse_wire_name::<skill_studio_core::ErrorCode>,
            help = "Stable error code in that result (for example, execution_failed)")]
        error_code: Option<skill_studio_core::ErrorCode>,
        #[command(flatten)]
        scope: ScopeArgs,
        #[arg(long)]
        json: bool,
    },
    /// Tell the maintainers something was missing, broken, or confusing.
    Feedback {
        /// What you were doing. 200 characters at most.
        #[arg(long)]
        task: Option<String>,
        /// missing, broken, confusing, or idea.
        #[arg(long, value_parser = ["missing", "broken", "confusing", "idea"])]
        kind: Option<String>,
        /// blocked, `worked_around`, or friction.
        #[arg(long, value_parser = ["blocked", "worked_around", "friction"])]
        impact: Option<String>,
        /// What happened, and what you expected. 4096 characters at most.
        #[arg(long)]
        description: Option<String>,
        /// The command or tool this is about.
        #[arg(long)]
        tool: Option<String>,
        /// Print the feedback id as JSON.
        #[arg(long)]
        json: bool,
    },
    /// Write one JSON Schema file per request/result DTO.
    #[command(hide = true)]
    Schema {
        /// Directory to write schema files into.
        #[arg(long)]
        out: Option<PathBuf>,
    },
    /// Print the command health rollup: count, failures, p50/p95 duration,
    /// and last error, per command, over the last 7 days of `timing.jsonl`.
    #[command(hide = true)]
    Health {
        /// Path to the timing log to read. Defaults to the desktop app's
        /// own `timing.jsonl` (its app data dir, resolved through `dirs` -
        /// the same file the desktop's Settings "Command health" card
        /// reads via its own Tauri command).
        #[arg(long)]
        timing_log: Option<PathBuf>,
        #[arg(long)]
        json: bool,
    },
    /// Stream one JSON line per revision change: an initial line with the
    /// current revision and inventory, then one line per change, until
    /// interrupted or `--max-seconds` passes.
    #[command(hide = true)]
    Watch {
        #[command(flatten)]
        scope: ScopeArgs,
        /// Suppress the initial full line when the current revision already
        /// equals this one.
        #[arg(long)]
        since: Option<u64>,
        /// Stop after this many seconds and exit 0. Leave it out to watch
        /// until Ctrl-C.
        #[arg(long, value_name = "SECONDS")]
        max_seconds: Option<u64>,
        #[arg(long)]
        json: bool,
    },
}

/// The one copy a change acts on: by skill name, or by the ref or full ID of
/// the copy when the name matches more than one.
struct TargetArgs {
    skill: Option<String>,
    copy: Option<String>,
}

#[derive(clap::Args)]
struct BatchTargets {
    /// Skills to change. With compact --json, also a copy's ref.
    #[arg(required_unless_present = "copy", conflicts_with = "copy")]
    skills: Vec<String>,
    /// One copy, when a name matches several: its ref, as scan and show
    /// --json print it, or its full ID.
    #[arg(long = "ref", value_name = "REF")]
    copy: Option<String>,
}

#[derive(clap::Subcommand)]
enum TelemetryCommand {
    /// Allow crash reports, anonymized traces, usage counts and agent feedback.
    On,
    /// Block crash reports, traces, usage counts and agent feedback.
    Off,
    /// Show whether telemetry and agent feedback are enabled.
    Status,
    /// Mark this Mac's usage counts as coming from someone who works on Skill
    /// Studio, so they can be left out of the totals.
    #[command(hide = true)]
    Internal,
}

#[derive(clap::Subcommand)]
enum ReviewCommand {
    /// Set a review date.
    Set {
        /// Skill to review.
        skill: String,
        /// Date to review it, as YYYY-MM-DD.
        date: String,
        #[command(flatten)]
        scope: ScopeArgs,
        #[command(flatten)]
        write: WriteArgs,
    },
    /// Clear a saved review date.
    Clear {
        /// Skill whose date to clear.
        skill: String,
        #[command(flatten)]
        scope: ScopeArgs,
        #[command(flatten)]
        write: WriteArgs,
    },
    /// List skills with a review date before today in UTC.
    Due {
        #[command(flatten)]
        args: ReviewArgs,
    },
}

#[derive(clap::Subcommand)]
enum RecoveryCommand {
    /// List the plans that block writes, with the paths each one may have
    /// left half done.
    List {
        #[command(flatten)]
        scope: ScopeArgs,
        #[command(flatten)]
        view: ViewArgs,
        #[arg(long)]
        json: bool,
    },
    /// Give up one interrupted plan, so writes run again. Changes no file
    /// the plan touched: check those paths by hand. This cannot be undone.
    Drop {
        /// Plan ID, as recovery list prints it.
        plan_id: String,
        #[command(flatten)]
        scope: ScopeArgs,
        #[arg(long)]
        json: bool,
    },
}

#[derive(clap::Subcommand)]
enum ForkCommand {
    /// Pull upstream changes into your fork, and list files that need you.
    Pull {
        #[command(flatten)]
        args: ForkActionArgs,
        /// Where you and upstream changed the same lines, keep yours.
        #[arg(long)]
        keep_mine: bool,
    },
    /// Go back to the original skill.
    ///
    /// Reinstalls it from its source. The `undo` command brings your copy back.
    /// A skill forked with --from keeps your text and only stops following.
    Undo(ForkActionArgs),
}

#[derive(clap::Args)]
struct ForkActionArgs {
    /// Name of the local fork.
    skill: String,
    #[command(flatten)]
    scope: ScopeArgs,
    /// Print the result as JSON.
    #[arg(long)]
    json: bool,
}

#[derive(clap::Subcommand)]
enum PackCommand {
    /// List every installed pack.
    ///
    /// Reads local files only, unless --remote is given.
    List {
        #[command(flatten)]
        args: PackArgs,
    },
    /// Show the packs with one source, as pack list prints it.
    Show {
        /// Pack source, as pack list prints it.
        source: String,
        #[command(flatten)]
        args: PackArgs,
    },
    /// Restore this project's declared skills and pins through npx skills.
    Restore {
        /// Agent to restore for. Repeat to use more than one.
        #[arg(long = "agent", value_name = "AGENT", value_parser = agent_arg)]
        agents: Vec<String>,
        #[command(flatten)]
        args: PackWriteArgs,
    },
    /// Install the skills of one git pack with npx skills add.
    Add {
        /// owner/repo or a git URL.
        source: String,
        /// Skills to install. Default: every skill of the pack that is not
        /// installed yet, read with git.
        #[arg(value_name = "SKILL")]
        skills: Vec<String>,
        /// Branch, tag or commit to pin the pack to.
        #[arg(long = "ref", value_name = "REF")]
        ref_pin: Option<String>,
        /// Agent to install for, as in add. Repeat for more than one.
        /// Default: universal (the shared folder).
        #[arg(long = "agent", value_name = "AGENT", value_parser = agent_arg)]
        harnesses: Vec<String>,
        #[command(flatten)]
        args: PackChangeArgs,
    },
    /// Update the skills of one pack, or of every pack with --all.
    ///
    /// Skips skills with local edits.
    Update {
        /// Pack source, as pack list prints it.
        #[arg(required_unless_present = "all")]
        source: Option<String>,
        /// Update every installed pack.
        #[arg(long, conflicts_with = "source")]
        all: bool,
        /// Also update skills with local edits. `undo` puts the edits back.
        #[arg(long)]
        overwrite_edits: bool,
        /// Also update skills from a source that is on the list of sources
        /// reported for malware.
        #[arg(long)]
        allow_reported_source: bool,
        #[command(flatten)]
        args: PackChangeArgs,
    },
    /// Remove the skills of one pack.
    ///
    /// Skips skills with local edits.
    Remove {
        /// Pack source, as pack list prints it.
        source: String,
        #[command(flatten)]
        args: PackChangeArgs,
    },
    /// Take a skills.sh pack from another git source, such as your fork.
    ///
    /// Installs its skills from there and keeps the old source as the pack's original.
    /// pack show <to> --remote then compares the two. Skips skills with
    /// local edits.
    SwitchSource {
        /// Pack source, as pack list prints it.
        source: String,
        /// owner/repo or a git URL to install from instead; add #ref to pin
        /// a branch or tag.
        to: String,
        /// Skills to move. Default: every skill of the pack.
        #[arg(value_name = "SKILL")]
        skills: Vec<String>,
        #[command(flatten)]
        args: PackWriteArgs,
    },
    /// Copy installed skills into a new folder that others can install.
    ///
    /// The folder is a pack: skills/<name>/ for each and a README with the install lines. Push the
    /// folder to git and anyone can install it with npx skills add. Writes
    /// nothing else and never overwrites a file.
    Export {
        /// New or empty folder to create the pack in.
        dir: PathBuf,
        /// Skills to put in the pack.
        #[arg(value_name = "SKILL", required = true)]
        skills: Vec<String>,
        /// Where the pack will live, as owner/repo or a git URL, for the
        /// README's install lines. Default: <owner>/<repo>.
        #[arg(long)]
        source: Option<String>,
        #[command(flatten)]
        args: PackChangeArgs,
    },
}

#[derive(clap::Args)]
struct PackWriteArgs {
    #[command(flatten)]
    scope: ScopeArgs,
    /// Only this project.
    #[arg(long, value_parser = scope::project_folder())]
    project_path: Option<PathBuf>,
    /// Print the plan and change nothing.
    #[arg(long)]
    dry_run: bool,
    #[arg(long)]
    json: bool,
}

/// [`PackWriteArgs`] for a change that also has a compact MCP answer.
#[derive(clap::Args)]
struct PackChangeArgs {
    #[command(flatten)]
    scope: ScopeArgs,
    /// Only this project. For add: install into this project.
    #[arg(long, value_parser = scope::project_folder())]
    project_path: Option<PathBuf>,
    /// Print the plan and change nothing.
    #[arg(long)]
    dry_run: bool,
    #[command(flatten)]
    format: FormatArgs,
}

impl PackChangeArgs {
    /// The compact answer of one change.
    fn compact(&self, operation: Operation, time: bool) -> CompactCall<'_> {
        let write = WriteArgs {
            dry_run: self.dry_run,
            format: self.format,
        };
        CompactCall {
            project: self.project_path.as_deref(),
            ..CompactCall::write(&self.scope, operation, write, time)
        }
    }

    fn detail(&self) -> AnswerDetail {
        self.format.detail.unwrap_or_default()
    }

    /// As [`PackWriteArgs::parts`], for text or the envelope.
    fn parts(&self) -> PackParts<'_> {
        let json = self.format.envelope(None);
        (&self.scope, self.project_path.as_ref(), self.dry_run, json)
    }
}

/// Scope, project, whether to only print the plan, and whether to print the
/// envelope.
type PackParts<'a> = (&'a ScopeArgs, Option<&'a PathBuf>, bool, bool);

impl PackWriteArgs {
    fn parts(&self) -> PackParts<'_> {
        (
            &self.scope,
            self.project_path.as_ref(),
            self.dry_run,
            self.json,
        )
    }
}

#[derive(clap::Args)]
struct PackArgs {
    #[command(flatten)]
    scope: ScopeArgs,
    /// Only this project.
    #[arg(long, value_parser = scope::project_folder())]
    project_path: Option<PathBuf>,
    /// Ask each git source for its newest commit and skills.
    #[arg(long)]
    remote: bool,
    #[command(flatten)]
    answer: AnswerArgs,
}

/// Which uses `usage` counts and how it groups them.
#[derive(clap::Args)]
struct UsageArgs {
    /// Only count uses by this agent.
    #[arg(long, value_name = "AGENT", value_parser = AgentId::parse_harness)]
    agent: Option<AgentId>,
    /// How many days back to count uses, 30 at most. Default 30.
    #[arg(long)]
    days: Option<u32>,
    /// Count uses from this date (YYYY-MM-DD or RFC 3339) instead of --days,
    /// 30 days ago at the earliest.
    #[arg(long)]
    since: Option<UsageTime>,
    /// Count uses before this date (YYYY-MM-DD or RFC 3339).
    #[arg(long)]
    until: Option<UsageTime>,
    /// Show only the N most used skills. Needs text or --json=full.
    #[arg(long, value_name = "N")]
    top: Option<usize>,
    /// With compact --json: one row per skill (default), agent or project.
    #[arg(long, value_name = "GROUP", requires = "json", value_parser = parse_wire_name::<UsageBy>)]
    by: Option<UsageBy>,
    /// With compact --json: also list skills with no uses.
    #[arg(long, requires = "json")]
    include_zero: bool,
    /// With compact --json: also list recent sessions, the skills each used
    /// and those it may have missed.
    #[arg(long, requires = "json")]
    sessions: bool,
    /// Compare agents: who uses each skill, who does not see its full
    /// description, and whether to keep it.
    #[arg(long, conflicts_with_all = ["since", "until", "top", "by", "include_zero", "sessions"])]
    compare: bool,
    /// With --compare or compact --json: this skill only.
    #[arg(value_name = "SKILL")]
    skill: Option<String>,
    /// With --compare: only skills this agent did not use. Add
    /// --agent for skills one agent uses and another does not.
    #[arg(long, value_name = "AGENT", requires = "compare", value_parser = AgentId::parse_harness)]
    not_used_by: Option<AgentId>,
}

impl UsageArgs {
    /// The MCP `usage` request.
    fn request(self, project: Option<PathBuf>, detail: AnswerDetail) -> UsageRequest {
        UsageRequest {
            days: self.days,
            since: self.since.map(|time| time.text),
            until: self.until.map(|time| time.text),
            agent: self.agent,
            project,
            skill: self.skill,
            by: self.by.unwrap_or_default(),
            include_zero: self.include_zero,
            compare: self.compare,
            not_used_by: self.not_used_by,
            sessions: self.sessions,
            detail,
            ..UsageRequest::default()
        }
    }
}

/// The filters that `scan` shares with the MCP `skills` tool.
#[derive(clap::Args)]
struct SkillsFilterArgs {
    /// With compact --json: only skills whose name or description has this text.
    #[arg(long, value_name = "TEXT", requires = "json")]
    query: Option<String>,
    /// With compact --json: only skills not used for this many days, 1 to 30.
    #[arg(long, value_name = "DAYS", requires = "json")]
    unused: Option<u32>,
    /// With compact --json: only skills this agent loads.
    #[arg(long, value_name = "AGENT", requires = "json", value_parser = AgentId::parse_harness)]
    agent: Option<AgentId>,
    /// With compact --json: only skills with a copy in this place: global (the
    /// shared folder), global/codex or project:app.
    #[arg(long = "where", value_name = "PLACE", requires = "json")]
    place: Option<String>,
    #[allow(clippy::doc_markdown)] // Backticks would show in --help.
    /// With compact --json: only skills with this status: broken, warning,
    /// update, duplicate, parked, turned_off, old_copy, changed_copy,
    /// mode_mismatch, review_due or missing.
    #[arg(long, value_name = "STATUS", requires = "json", value_parser = parse_wire_name::<SkillStatus>)]
    status: Option<SkillStatus>,
    /// With compact --json: only skills loaded as manual or auto, by --agent
    /// or else by any agent.
    #[arg(long, value_name = "MODE", requires = "json", value_parser = parse_wire_name::<ModeFilter>)]
    mode: Option<ModeFilter>,
    /// With compact --json: only skills that are manual for one agent and
    /// auto for another, parked copies too.
    #[arg(long, requires = "json", conflicts_with = "conflicts")]
    mismatches: bool,
    /// With compact --json: skills whose copies differ, of the named skills
    /// or of all.
    #[arg(long, requires = "json")]
    conflicts: bool,
    /// With compact --json: uses (default) or name.
    #[arg(long, value_name = "ORDER", requires = "json", value_parser = parse_wire_name::<SkillsSort>)]
    sort: Option<SkillsSort>,
}

impl SkillsFilterArgs {
    /// The first flag given, which only compact `--json` has an answer for.
    fn given(&self) -> Option<&'static str> {
        [
            (self.query.is_some(), "--query"),
            (self.unused.is_some(), "--unused"),
            (self.agent.is_some(), "--agent"),
            (self.place.is_some(), "--where"),
            (self.status.is_some(), "--status"),
            (self.mode.is_some(), "--mode"),
            (self.mismatches, "--mismatches"),
            (self.conflicts, "--conflicts"),
            (self.sort.is_some(), "--sort"),
        ]
        .into_iter()
        .find_map(|(given, flag)| given.then_some(flag))
    }
}

/// What `listing` predicts or compares with, in the text and `--json=full`.
#[derive(clap::Args)]
struct ForecastArgs {
    /// Also show this project's sessions. It must be in the scope.
    #[arg(long = "for-project")]
    for_project: Option<PathBuf>,
    /// Predict Claude Code at this `skillListingBudgetFraction`, for example 0.02.
    #[arg(long = "claude-fraction")]
    claude_fraction: Option<f64>,
    /// Predict Claude Code with this context window, in tokens.
    #[arg(long = "claude-context")]
    claude_context: Option<u64>,
    /// Predict Codex at this `skills.max_context_tokens`.
    #[arg(long = "codex-max-tokens")]
    codex_max_tokens: Option<u64>,
    /// Compare Claude Code with this session transcript (.jsonl) instead of the newest one.
    #[arg(long = "claude-session")]
    claude_session: Option<PathBuf>,
    /// Compare Codex with this session rollout (rollout-*.jsonl) instead of the newest one.
    #[arg(long = "codex-session")]
    codex_session: Option<PathBuf>,
}

impl ForecastArgs {
    /// The first flag given, which compact `--json` has no answer for.
    fn given(&self) -> Option<&'static str> {
        [
            (self.for_project.is_some(), "--for-project"),
            (self.claude_fraction.is_some(), "--claude-fraction"),
            (self.claude_context.is_some(), "--claude-context"),
            (self.codex_max_tokens.is_some(), "--codex-max-tokens"),
            (self.claude_session.is_some(), "--claude-session"),
            (self.codex_session.is_some(), "--codex-session"),
        ]
        .into_iter()
        .find_map(|(given, flag)| given.then_some(flag))
    }

    fn request(self) -> skill_studio_core::listing_visibility::ListingRequest {
        skill_studio_core::listing_visibility::ListingRequest {
            project_path: self
                .for_project
                .map(|p| std::fs::canonicalize(&p).unwrap_or(p)),
            claude_budget_fraction: self.claude_fraction,
            claude_context_window_tokens: self.claude_context,
            codex_max_context_tokens: self.codex_max_tokens,
            claude_transcript: self.claude_session,
            codex_transcript: self.codex_session,
        }
    }
}

/// Which changes `events` lists.
#[derive(clap::Args)]
struct EventsArgs {
    /// Only show changes to this skill.
    #[arg(value_name = "SKILL")]
    skill: Option<String>,
    /// With compact --json: changes from this date (YYYY-MM-DD or RFC 3339).
    /// Default 7 days ago. Use 1970-01-01 for all of them.
    #[arg(long, requires = "json")]
    since: Option<UsageTime>,
    /// With compact --json: changes before this date (YYYY-MM-DD or RFC 3339).
    #[arg(long, requires = "json")]
    until: Option<UsageTime>,
    /// Most changes to show. Default: 10 as text, 200 with --json=full, and
    /// what fits in 4 KB with compact --json.
    #[arg(long)]
    limit: Option<u32>,
    /// Only show changes older than this one: page.next, or an id from this list.
    #[arg(long)]
    cursor: Option<String>,
    /// Also check which files changed after each change.
    #[arg(long)]
    check_drift: bool,
}

/// A checked date, with the text that a page cursor is bound to.
#[derive(Clone)]
struct UsageTime {
    text: String,
    at: chrono::DateTime<chrono::Utc>,
}

impl std::str::FromStr for UsageTime {
    type Err = String;

    fn from_str(text: &str) -> Result<Self, String> {
        skill_studio_host::parse_usage_time(text).map(|at| Self {
            text: text.to_owned(),
            at,
        })
    }
}

/// Paging, detail and format of a read that also has a compact MCP answer.
#[derive(clap::Args)]
#[command(mut_arg("cursor", |arg| arg.help("With --json: continue from page.next (page.next_cursor with --json=full). Repeat the same scope and filters")))]
struct AnswerArgs {
    #[command(flatten)]
    view: ViewArgs,
    #[command(flatten)]
    format: FormatArgs,
}

/// Detail and format of a read that also has a compact MCP answer.
#[derive(clap::Args, Clone, Copy)]
struct FormatArgs {
    /// With compact --json: full adds paths, versions and reasons, up to 32 KB instead of 4 KB.
    #[arg(long, requires = "json", value_parser = parse_wire_name::<AnswerDetail>)]
    detail: Option<AnswerDetail>,
    /// Print the answer of the matching MCP tool. Use --json=full for the original envelope.
    #[arg(long, value_enum, num_args = 0..=1, require_equals = true, default_missing_value = "compact", value_name = "FORMAT")]
    json: Option<JsonFormat>,
}

/// Preview, detail and format of a change that also has a compact MCP answer.
#[derive(clap::Args, Clone, Copy)]
struct WriteArgs {
    /// With compact --json: show what would change, without changing it.
    #[arg(long, requires = "json")]
    dry_run: bool,
    #[command(flatten)]
    format: FormatArgs,
}

impl WriteArgs {
    /// As [`FormatArgs::envelope`], and refuses `--dry-run`.
    fn envelope(self, compact_only: Option<&str>) -> bool {
        self.format
            .envelope(compact_only.or(self.dry_run.then_some("--dry-run")))
    }
}

impl BatchTargets {
    /// Every named skill, or the one copy.
    fn skills(self) -> Vec<String> {
        self.copy.map_or(self.skills, |copy| vec![copy])
    }

    /// The one skill or copy that the text and the envelope of `turn-off`
    /// and `turn-on` act on.
    fn one(self) -> TargetArgs {
        TargetArgs {
            skill: only_skill(self.skills),
            copy: self.copy,
        }
    }
}

/// The first skill. Refuses more than one, which only the compact answer takes.
fn only_skill(skills: Vec<String>) -> Option<String> {
    if skills.len() > 1 {
        refuse_arguments("Several skills at once require compact --json");
    }
    skills.into_iter().next()
}

impl AnswerArgs {
    /// Paging for text or the envelope, and whether to print the envelope.
    fn envelope(self, compact_only: Option<&str>) -> (ViewRequest, bool) {
        (self.view.into(), self.format.envelope(compact_only))
    }
}

impl FormatArgs {
    fn is_compact(self) -> bool {
        matches!(self.json, Some(JsonFormat::Compact))
    }

    /// Whether to print the envelope instead of text. Refuses `--detail`
    /// and, when it is set, `compact_only`.
    fn envelope(self, compact_only: Option<&str>) -> bool {
        if let Some(flag) = compact_only.or(self.detail.map(|_| "--detail")) {
            refuse_arguments(format!("{flag} requires compact --json"));
        }
        self.json.is_some()
    }
}

/// Exits as clap does for flags that do not work together.
fn refuse_arguments(message: impl std::fmt::Display) -> ! {
    Cli::command()
        .error(clap::error::ErrorKind::ArgumentConflict, message)
        .exit()
}

/// Which rows to print. JSON lists keep rows until the answer is 32 KB and
/// `page.next_cursor` gets the rest; text lists stop after 10 rows.
#[derive(clap::Args, Default)]
struct ViewArgs {
    /// Print at most N rows of each list; 0 prints only the totals.
    #[arg(long, value_name = "N")]
    limit: Option<usize>,
    /// With --json: continue after an earlier answer, from its
    /// `page.next_cursor`. Repeat the same scope and filters.
    #[arg(long, requires = "json")]
    cursor: Option<String>,
    /// With --json: keep only these row fields, comma-separated.
    #[arg(long, value_delimiter = ',', requires = "json")]
    fields: Vec<String>,
    /// With --json: count all rows by this field, in page.counts.
    #[arg(long, value_name = "FIELD", requires = "json")]
    count_by: Option<String>,
}

impl From<ViewArgs> for ViewRequest {
    fn from(args: ViewArgs) -> Self {
        Self {
            limit: args.limit,
            cursor: args.cursor,
            fields: args.fields,
            count_by: args.count_by,
        }
    }
}

#[derive(clap::Args)]
struct ReviewArgs {
    #[command(flatten)]
    scope: ScopeArgs,
    #[arg(long)]
    json: bool,
}

/// `skill-studio` alone, or with only flags, means `skill-studio status`.
fn args_or_status(args: impl Iterator<Item = OsString>) -> Vec<OsString> {
    let mut args: Vec<OsString> = args.collect();
    let first = args.iter().skip(1).position(|arg| arg != "--time");
    let at = first.map_or(args.len(), |index| index + 1);
    let word = args.get(at).map(|arg| arg.to_string_lossy());
    let asks_status = word.is_none_or(|word| {
        word.starts_with('-') && !["-h", "--help", "-V", "--version"].contains(&word.as_ref())
    });
    if asks_status {
        args.insert(at, "status".into());
    }
    args
}

fn main() -> ExitCode {
    if std::env::args().nth(1).as_deref() == Some("--perf-build-id") {
        println!(
            "{}",
            option_env!("SKILL_STUDIO_PERF_BUILD").unwrap_or("unmarked")
        );
        return ExitCode::SUCCESS;
    }
    // Parse before telemetry starts: `mcp` reports as its own surface, and
    // `run_stdio` sets that up itself.
    let mut matches =
        help::with_help(Cli::command()).get_matches_from(args_or_status(std::env::args_os()));
    let command_name = matches.subcommand_name().unwrap_or("cli").to_owned();
    let isolated_home = command_uses_isolated_home(&matches);
    let cli = Cli::from_arg_matches_mut(&mut matches).unwrap_or_else(|error| error.exit());
    // Offline evaluation never starts telemetry or opens history.
    if let Command::Eval(args) = &cli.command {
        let start = std::time::Instant::now();
        let status = eval::run(args);
        if cli.time {
            eprintln!("eval .... {} ms", start.elapsed().as_millis());
        }
        return status;
    }
    if matches!(cli.command, Command::Mcp) {
        return match skill_studio_mcp::run_stdio() {
            Ok(stopped) => stopped.exit_code(),
            Err(err) => {
                eprintln!("The MCP server stopped: {err}");
                ExitCode::FAILURE
            }
        };
    }

    // Consent lives on the real machine. `--home` / `--fixture` do not move
    // it, and they must not write the one-time notice (or its lock) into the
    // ambient home either - suppress sending for those isolated scopes.
    // `telemetry off` opts out before this process starts a client, so that
    // command does not send one last trace.
    let home = dirs::home_dir().unwrap_or_else(|| PathBuf::from("/"));
    let opting_out = matches!(
        cli.command,
        Command::Telemetry {
            action: TelemetryCommand::Off
        }
    );
    let allowed = !opting_out
        && !isolated_home
        && skill_studio_host::telemetry::consent_with_env(
            skill_studio_host::telemetry::consent_from_registry(&home),
            &skill_studio_host::telemetry::TelemetryProcessEnv::from_process(),
        );
    let send = if allowed && skill_studio_host::telemetry::dsn_available() {
        match skill_studio_host::telemetry::record_cli_notice(&home, &scope::machine_lease_root()) {
            skill_studio_host::telemetry::NoticeRecord::Recorded => {
                eprintln!("{}", skill_studio_host::telemetry::TELEMETRY_NOTICE);
                true
            }
            skill_studio_host::telemetry::NoticeRecord::Already => true,
            skill_studio_host::telemetry::NoticeRecord::Failed => false,
        }
    } else {
        false
    };
    let counts_as_use = !matches!(cli.command, Command::Telemetry { .. });
    let _telemetry_guard = skill_studio_host::telemetry::init(
        skill_studio_host::telemetry::Surface::Cli,
        env!("CARGO_PKG_VERSION"),
        // Re-check a saved off before each send so `telemetry off` stops an
        // already-running `watch` without waiting for process exit.
        skill_studio_host::telemetry::Consent::with_home(send, home),
    );

    let Some(timing) = skill_studio_host::telemetry::Invocation::start() else {
        return dispatch(cli);
    };
    if counts_as_use {
        // A run whose notice could not be shown sends nothing at all.
        skill_studio_host::telemetry::record_active(&scope::data_root(), || true);
    }
    let status = timing.span.enter(|| dispatch(cli));
    timing.finish(
        "cli.command",
        &command_name,
        status == ExitCode::SUCCESS,
        None,
    );
    status
}

/// `--home` / `--fixture` select a disposable scope. Telemetry must not write
/// the one-time notice (or its lock) into the ambient home for those runs.
fn command_uses_isolated_home(matches: &clap::ArgMatches) -> bool {
    // `try_get_one`: the root Cli has neither id; only ScopeArgs subcommands do.
    let isolated = |id: &str| {
        matches
            .try_get_one::<PathBuf>(id)
            .ok()
            .flatten()
            .is_some_and(|path| !path.as_os_str().is_empty())
    };
    if isolated("home") || isolated("fixture") {
        return true;
    }
    matches
        .subcommand()
        .is_some_and(|(_, sub)| command_uses_isolated_home(sub))
}

fn dispatch(cli: Cli) -> ExitCode {
    let time = cli.time;
    match cli.command {
        Command::Status {
            scope,
            cursor,
            format,
        } => run_status(&scope, cursor, format, time),
        Command::Show {
            skill,
            scope,
            answer,
        } => run_show(&scope, &skill, answer, time),
        Command::Scan {
            source,
            root,
            copy_status,
            scope,
            skills,
            filter,
            timings,
            answer,
        } => run_scan(
            &scope,
            ScanRequest {
                source,
                root: root.map(|_| skill_studio_core::dto::ScanRoot::Library),
                copy_status,
                skills: skills.into_iter().map(SkillName).collect(),
                timings,
            },
            filter,
            answer,
            time,
        ),
        Command::Diagnose {
            scope,
            skills,
            timings,
            view,
            json,
        } => run_diagnose(&scope, skills, timings, &view.into(), json, time),
        Command::Capabilities {
            scope,
            harnesses,
            observe,
            tools,
            json,
        } => run_capabilities(&scope, harnesses, observe, tools, json, time),
        Command::Harnesses { scope, json } => run_harnesses(&scope, json, time),
        Command::PreviewRepair { scope, copy, json } => {
            run_preview_repair(&scope, &copy, json, time)
        }
        Command::ApplyRepair {
            scope,
            preview_json,
            json,
        } => run_apply_repair(&scope, &preview_json, json, time),
        Command::Events {
            scope,
            filter,
            format,
        } => run_events(&scope, filter, format, time),
        Command::Restore {
            scope,
            event_id,
            force,
            write,
        } => run_restore(&scope, event_id, force, write, time),
        Command::Undo {
            event_id,
            scope,
            force,
            write,
        } => run_undo(&scope, event_id, force, write, time),
        Command::Review { action } => run_review(action, time),
        Command::Library {
            all,
            source,
            skills,
            copy_status,
            scope,
            days,
            since,
            until,
            sort,
            top,
            modes,
            view,
            json,
        } => {
            let request = skill_studio_core::library::LibraryRequest {
                all,
                source,
                skills,
                copy_status,
                modes: modes.into_iter().collect(),
                days: Some(days),
                since,
                until,
                top,
                sort: sort.map(|value| {
                    if value == "uses" {
                        skill_studio_core::library::LibrarySort::Uses
                    } else {
                        skill_studio_core::library::LibrarySort::Name
                    }
                }),
            };
            run_library(&scope, &request, &view.into(), json, time)
        }
        Command::Fork {
            skill,
            from,
            action,
            scope,
            json,
        } => match action {
            Some(ForkCommand::Undo(args)) => run_fork_job(
                args.skill,
                &args.scope,
                args.json,
                time,
                Operation::Unfork,
                skill_studio_core::ops_fork::unfork,
                receipts_text::unforked,
            ),
            Some(ForkCommand::Pull { args, keep_mine }) => run_fork_job(
                args.skill,
                &args.scope,
                args.json,
                time,
                Operation::PullUpstream,
                |rt, ctx, fork| {
                    let request = skill_studio_core::ops_fork::PullUpstreamRequest {
                        fork: fork.clone(),
                        keep_mine,
                    };
                    skill_studio_core::ops_fork::pull_upstream(rt, ctx, &request)
                },
                receipts_text::pulled,
            ),
            None => match skill {
                Some(skill) => run_fork_job(
                    skill,
                    &scope,
                    json,
                    time,
                    Operation::Fork,
                    |rt, ctx, fork| {
                        let request = skill_studio_core::ops_fork::ForkFromRequest {
                            fork: fork.clone(),
                            from,
                        };
                        skill_studio_host::fork(rt, ctx, &request)
                    },
                    receipts_text::forked,
                ),
                None => unreachable!("clap requires a skill name or a fork action"),
            },
        },
        Command::Pack { action } => run_pack(action, time),
        Command::Recovery { action } => run_recovery(action, time),
        Command::Usage {
            scope,
            filter,
            answer,
        } => run_usage(&scope, filter, answer, time),
        Command::Eval(_) | Command::Mcp => unreachable!("handled before telemetry starts"),
        Command::Add {
            scope,
            source,
            method,
            harnesses,
            copy,
            project_path,
            name,
            trust,
            allow_reported_source,
            write,
        } => run_add(
            &scope,
            AddArgs {
                source,
                method,
                harnesses,
                copy,
                project: project_path,
                name,
                trust,
                allow_reported_source,
            },
            write,
            time,
        ),
        Command::Fix {
            scope,
            skills,
            all,
            write,
        } => run_fix(&scope, skills, all, write, time),
        Command::InstallPreferences {
            scope,
            project_path,
            json,
        } => run_install_preferences(&scope, project_path, json, time),
        Command::Conflicts {
            skill,
            scope,
            view,
            json,
        } => run_diagnose_conflict(&scope, skill.as_deref(), &view.into(), json, time),
        Command::ServedSkills { server, url, json } => output::served_skills(&server, &url, json),
        Command::Extras {
            scope,
            agent,
            answer,
        } => {
            if answer.format.is_compact() {
                let request = ExtrasListRequest {
                    agent,
                    detail: answer.format.detail.unwrap_or_default(),
                    ..Default::default()
                };
                CompactCall::local(&scope, Operation::Extras, answer, time).run(
                    &("extras", &request),
                    |rt, ctx| {
                        skill_studio_host::agent_report_reads::extras_answer(rt, ctx, &request)
                    },
                )
            } else {
                let (view, json) = answer.envelope(agent.map(|_| "--agent"));
                run_extras(&scope, &view, json, time)
            }
        }
        Command::Links {
            skill,
            agent,
            missing,
            unverified,
            scope,
            view,
            json,
        } => run_links(
            &scope,
            skill_studio_core::ops_skill_links::SkillLinksRequest {
                skill,
                agent: None,
                missing_only: missing,
                include_unverified: unverified,
            },
            agent.as_deref(),
            &view.into(),
            json,
            time,
        ),
        Command::Sessions {
            scope,
            view,
            for_project,
            sessions,
            actions,
            days,
            json,
        } => {
            let request = skill_studio_core::skill_sessions::SkillSessionsRequest {
                project_path: for_project.map(|p| std::fs::canonicalize(&p).unwrap_or(p)),
                sessions,
            };
            run_skill_sessions(&scope, &request, &view.into(), actions, days, json, time)
        }
        Command::Listing {
            scope,
            agent,
            forecast,
            answer,
        } => run_listing(&scope, agent, forecast, answer, time),
        Command::Invocation {
            scope,
            mismatches: true,
            view,
            write,
            ..
        } => run_invocation_mismatches(&scope, &view.into(), write.envelope(None), time),
        Command::Invocation {
            scope,
            skills,
            manual,
            auto,
            mismatches: false,
            view,
            write,
        } => run_invocation(
            &scope,
            skills,
            if manual {
                Some(InvocationPolicy::UserOnly)
            } else if auto {
                Some(InvocationPolicy::Both)
            } else {
                None
            },
            &view.into(),
            write,
            time,
        ),
        Command::Doctor { scope, view, json } => run_doctor(&scope, &view.into(), json, time),
        Command::Telemetry { action } => run_telemetry(&action),
        Command::TurnOff {
            scope,
            target,
            project_path,
            agent,
            dry_run,
            confirm,
            format,
        } => {
            if format.is_compact() {
                let write = WriteArgs { dry_run, format };
                return run_agent_switch(
                    &scope,
                    Operation::TurnOffForAgent,
                    target,
                    project_path,
                    agent,
                    confirm,
                    write,
                    time,
                );
            }
            let mode = if dry_run {
                TurnOffMode::Check
            } else if confirm {
                TurnOffMode::Apply
            } else {
                TurnOffMode::Unconfirmed
            };
            run_turn_off(
                &scope,
                &target.one(),
                project_path.as_deref(),
                &agent,
                mode,
                format.envelope(None),
                time,
            )
        }
        Command::TurnOn {
            scope,
            target,
            project_path,
            agent,
            write,
            confirm,
        } => {
            if write.format.is_compact() {
                return run_agent_switch(
                    &scope,
                    Operation::TurnOnForAgent,
                    target,
                    project_path,
                    agent,
                    confirm,
                    write,
                    time,
                );
            }
            run_turn_on(
                &scope,
                &target.one(),
                project_path.as_deref(),
                &agent,
                confirm,
                write.envelope(None),
                time,
            )
        }
        Command::Remove {
            scope,
            target,
            place,
            write,
        } => run_remove(&scope, target, place, write, time),
        Command::Park {
            scope,
            target,
            write,
        } => run_park_targets(&scope, target, write, time),
        Command::Split {
            scope,
            target,
            harnesses,
            write,
        } => run_split(&scope, target, &harnesses, write, time),
        Command::Unpark {
            scope,
            target,
            write,
        } => run_unpark_targets(&scope, target, write, time),
        Command::Outdated {
            scope,
            skills,
            answer,
        } => run_outdated(&scope, skills, answer, time),
        Command::SweepQuarantine { scope, json } => run_sweep_quarantine(&scope, json, time),
        Command::Update {
            names,
            all,
            project_path,
            dry_run,
            overwrite_edits,
            allow_reported_source,
            scope,
            format,
        } => {
            let action = PackCommand::Update {
                source: None,
                all,
                overwrite_edits,
                allow_reported_source,
                args: PackChangeArgs {
                    scope,
                    project_path,
                    dry_run,
                    format,
                },
            };
            run_pack_action(action, names, time)
        }
        Command::Schema { out } => output::write_schemas(out),
        Command::Feedback {
            task,
            kind,
            impact,
            description,
            tool,
            json,
        } => run_feedback(task, kind, impact, description, tool.as_deref(), json),
        Command::ReportProblem {
            correlation_id,
            operation,
            error_code,
            scope,
            json,
        } => {
            use skill_studio_core::problem_report::{
                report_problem, ProblemReport, ProblemReportRequest,
            };
            let rt = match build_runtime_write::<ProblemReport>(
                &scope,
                Operation::ReportProblem,
                json,
            ) {
                Ok(rt) => rt,
                Err(code) => return code,
            };
            let ctx = OpContext::uncancellable(CorrelationId(ulid::Ulid::generate().to_string()));
            let req = ProblemReportRequest {
                correlation_id,
                operation,
                error_code,
            };
            let result = report_problem(&rt, &ctx, &req);
            let envelope =
                ResultEnvelope::from_result(Operation::ReportProblem, &rt.scope, &ctx, result);
            finish(&envelope, json, time, |answer| {
                if let Some(report) = &answer.data {
                    println!("{}", report.path.display());
                }
            })
        }
        Command::Health { timing_log, json } => run_health(timing_log, json),
        Command::Watch {
            scope,
            since,
            max_seconds,
            json,
        } => run_watch(&scope, since, max_seconds, json, time),
    }
}

fn parse_wire_name<T: serde::de::DeserializeOwned>(raw: &str) -> Result<T, String> {
    serde_json::from_value(serde_json::Value::String(raw.to_owned())).map_err(|e| e.to_string())
}

/// Prints an op's timing to stderr when `--time` was passed: the op line,
/// then one indented line per step, in the order they were recorded.
/// Silent when `--time` was not passed or the call recorded no timing (a
/// scope-construction failure, which never reaches an op function).
fn print_timing(time: bool, timing: Option<&skill_studio_core::timing::OpTiming>) {
    if !time {
        return;
    }
    let Some(timing) = timing else {
        return;
    };
    eprintln!("{} .... {} ms", timing.op, timing.elapsed_ms);
    for step in &timing.steps {
        eprintln!("  {} .... {} ms", step.name, step.elapsed_ms);
    }
}

/// Like [`build_runtime`], but wires a real [`skill_studio_host::SqliteHistoryOpener`]
/// bound to `<history_root>/events.sqlite3` in place of the no-op history
/// opener, so [`skill_studio_core::ports::MutationSession::begin`]
/// (`apply-repair`, `restore`) has a store to write. A write command that
/// cannot take the exclusive lease surfaces as the ordinary `scope_busy`
/// error envelope from the failed operation call, not a hang: the lease
/// acquire in the core has its own bounded wait and returns
/// [`skill_studio_core::ErrorCode::ScopeBusy`] rather than blocking forever.
fn build_runtime_write<T: ops::Outcome + serde::Serialize>(
    scope: &ScopeArgs,
    operation: Operation,
    json: bool,
) -> Result<Runtime, ExitCode> {
    build_runtime_write_with_project::<T>(scope, operation, json, None)
}

/// Like [`build_runtime_write`], but folds `extra_project` into the scope
/// before it resolves, for commands that take `--project-path`.
fn build_runtime_write_with_project<T: ops::Outcome + serde::Serialize>(
    scope: &ScopeArgs,
    operation: Operation,
    json: bool,
    extra_project: Option<&std::path::Path>,
) -> Result<Runtime, ExitCode> {
    let (mut runtime_scope, lease_root) = scope.resolve_with_extra_project(extra_project);
    if operation == Operation::ReportProblem {
        runtime_scope.projects =
            skill_studio_core::scope::ProjectSelection::Explicit { paths: Vec::new() };
    }
    let reads_only = matches!(operation, Operation::ListEvents | Operation::Outdated);
    write_runtime(scope, &runtime_scope, lease_root, operation, reads_only)
        .map_err(|err| finish_scope_error::<T>(operation, &err, &runtime_scope, json))
}

/// A runtime that can change skills. A fixture is read-only, so it takes
/// only an operation that `reads_only`.
fn write_runtime(
    scope: &ScopeArgs,
    runtime_scope: &skill_studio_core::RuntimeScope,
    lease_root: PathBuf,
    operation: Operation,
    reads_only: bool,
) -> Result<Runtime, CoreError> {
    let catalog = Arc::new(HarnessCatalog::builtin());
    let db_path = runtime_scope.history_root.join("events.sqlite3");
    let mut ports = skill_studio_host::default_ports_for_scope(lease_root, catalog, runtime_scope);
    ports.history = Arc::new(
        skill_studio_host::SqliteHistoryOpener::new(db_path)
            .with_desktop_backups_for(operation, scope.platform_data_root()),
    );
    ports.telemetry = skill_studio_host::telemetry::port(
        skill_studio_host::telemetry::Surface::Cli,
        env!("CARGO_PKG_VERSION"),
    );
    ports.spawner = Some(Arc::new(scope.process_spawner(&runtime_scope.home_root)));
    if runtime_scope.kind == skill_studio_core::scope::ScopeKind::Fixture && !reads_only {
        return Err(CoreError::new(
            skill_studio_core::ErrorCode::InvalidScope,
            "Fixture scope is read-only; writes are refused.",
        ));
    }
    Runtime::new(runtime_scope, ports).map(skill_studio_host::with_remotes)
}

fn build_runtime<T: ops::Outcome + serde::Serialize>(
    scope: &ScopeArgs,
    operation: Operation,
    json: bool,
) -> Result<Runtime, ExitCode> {
    build_runtime_with_project::<T>(scope, operation, json, None)
}

/// Like [`build_runtime`], but folds `extra_project` into the scope so a
/// read of an untracked project stays inside the scope.
fn build_runtime_with_project<T: ops::Outcome + serde::Serialize>(
    scope: &ScopeArgs,
    operation: Operation,
    json: bool,
    extra_project: Option<&std::path::Path>,
) -> Result<Runtime, ExitCode> {
    build_runtime_with_project_and_history::<T>(scope, operation, json, extra_project, false)
}

/// Read runtime with a real `SQLite` history opener, for `show`. Unlike
/// [`build_runtime_write`], fixture scope stays allowed: it only opens
/// history read-if-exists and writes nothing.
fn build_runtime_history_read<T: ops::Outcome + serde::Serialize>(
    scope: &ScopeArgs,
    operation: Operation,
    json: bool,
) -> Result<Runtime, ExitCode> {
    build_runtime_with_project_and_history::<T>(scope, operation, json, None, true)
}

fn build_runtime_with_project_and_history<T: ops::Outcome + serde::Serialize>(
    scope: &ScopeArgs,
    operation: Operation,
    json: bool,
    extra_project: Option<&std::path::Path>,
    sqlite_history: bool,
) -> Result<Runtime, ExitCode> {
    let (runtime_scope, lease_root) = scope.resolve_with_extra_project(extra_project);
    read_runtime(scope, &runtime_scope, lease_root, operation, sqlite_history)
        .map_err(|err| finish_scope_error::<T>(operation, &err, &runtime_scope, json))
}

fn read_runtime(
    scope: &ScopeArgs,
    runtime_scope: &skill_studio_core::RuntimeScope,
    lease_root: PathBuf,
    operation: Operation,
    sqlite_history: bool,
) -> Result<Runtime, skill_studio_core::CoreError> {
    let catalog = Arc::new(HarnessCatalog::builtin());
    let mut ports = skill_studio_host::default_ports_for_scope(lease_root, catalog, runtime_scope);
    if sqlite_history {
        let db_path = runtime_scope.history_root.join("events.sqlite3");
        ports.history = Arc::new(
            skill_studio_host::SqliteHistoryOpener::new(db_path)
                .with_desktop_backups_for(operation, scope.platform_data_root()),
        );
    } else {
        ports.history = Arc::new(skill_studio_host::GuardedNoHistoryOpener::new(
            runtime_scope.history_root.clone(),
        ));
    }
    ports.telemetry = skill_studio_host::telemetry::port(
        skill_studio_host::telemetry::Surface::Cli,
        env!("CARGO_PKG_VERSION"),
    );
    ports.spawner = Some(Arc::new(scope.process_spawner(&runtime_scope.home_root)));
    Runtime::new(runtime_scope, ports).map(skill_studio_host::with_remotes)
}

/// Reports a rejected scope through the same output and telemetry path as a finished operation.
fn finish_scope_error<T: ops::Outcome + serde::Serialize>(
    operation: Operation,
    err: &skill_studio_core::CoreError,
    scope: &skill_studio_core::RuntimeScope,
    json: bool,
) -> ExitCode {
    let envelope = ResultEnvelope::<T>::from_scope_error(
        operation,
        scope,
        CorrelationId(ulid::Ulid::generate().to_string()),
        err,
    );
    finish_view(&envelope, &ViewRequest::default(), &(), json, false, |_| {})
}

fn exit_code(status: i32) -> ExitCode {
    ExitCode::from(status.clamp(0, 255) as u8)
}

fn parse_library_copy_status(
    value: &str,
) -> Result<skill_studio_core::library::LibraryCopyStatus, String> {
    match value {
        "old" => Ok(skill_studio_core::library::LibraryCopyStatus::Old),
        "changed" => Ok(skill_studio_core::library::LibraryCopyStatus::Changed),
        other => parse_copy_status(other)
            .map(Into::into)
            .map_err(|_| "expected link, same, old or changed".into()),
    }
}

/// An agent id as typed, in its current spelling.
#[allow(clippy::unnecessary_wraps)]
fn agent_arg(raw: &str) -> Result<String, std::convert::Infallible> {
    Ok(AgentId::current(raw).to_owned())
}

fn parse_agent_mode(
    value: &str,
) -> Result<(String, skill_studio_core::ops_invocation::InvocationMode), String> {
    use skill_studio_core::ops_invocation::InvocationMode;
    match value.split_once('=') {
        Some((agent, "manual")) if !agent.is_empty() => {
            Ok((AgentId::current(agent).into(), InvocationMode::Manual))
        }
        Some((agent, "auto")) if !agent.is_empty() => {
            Ok((AgentId::current(agent).into(), InvocationMode::Auto))
        }
        _ => Err("expected AGENT=manual or AGENT=auto".into()),
    }
}

fn parse_copy_status(value: &str) -> Result<CopyStatus, String> {
    CopyStatus::ALL
        .into_iter()
        .find(|status| status.as_str() == value)
        .ok_or_else(|| "expected link, same, differs or stale".into())
}

fn run_scan(
    scope: &ScopeArgs,
    req: ScanRequest,
    filter: SkillsFilterArgs,
    answer: AnswerArgs,
    time: bool,
) -> ExitCode {
    if answer.format.is_compact() {
        return run_skills_list(scope, req, filter, answer, time);
    }
    let (view, json) = answer.envelope(filter.given());
    let (req, view) = (&req, &view);
    let rt = match build_runtime::<skill_studio_core::dto::Inventory>(scope, Operation::Scan, json)
    {
        Ok(rt) => rt,
        Err(code) => return code,
    };
    let ctx = OpContext::uncancellable(CorrelationId(ulid::Ulid::generate().to_string()));
    let result = ops::scan(&rt, &ctx, req);
    let envelope = ResultEnvelope::from_result(Operation::Scan, &rt.scope, &ctx, result);
    finish_view(&envelope, view, req, json, time, |envelope| {
        output::print_data(envelope, view.limit, |data, view| {
            eprint!("{}", lists_text::scan_notes(&data.observations, view));
            let text = lists_text::scan_text(data, !req.skills.is_empty(), view);
            let missing = not_installed(
                &rt,
                &ctx,
                &req.skills,
                |name| {
                    data.skills.iter().any(|skill| skill.name == *name)
                        || data.lock_only.iter().any(|entry| entry.name == *name)
                },
                view,
            );
            with_missing(text, &missing)
        });
    })
}

/// The MCP `skills` answer, for `scan`.
fn run_skills_list(
    scope: &ScopeArgs,
    scan: ScanRequest,
    filter: SkillsFilterArgs,
    answer: AnswerArgs,
    time: bool,
) -> ExitCode {
    let only_envelope = [
        (scan.root.is_some(), "--root"),
        (scan.copy_status.is_some(), "--copy-status"),
        (scan.timings, "--timings"),
    ];
    if let Some((_, flag)) = only_envelope.iter().find(|(given, _)| *given) {
        refuse_arguments(format!("{flag} requires the text or --json=full"));
    }
    if !scan.skills.is_empty() && !filter.conflicts {
        refuse_arguments(
            "Naming a skill with compact --json requires --conflicts. For one skill, use `show NAME --json`; to search, use `scan --query TEXT --json`",
        );
    }
    let count_by = answer.view.count_by.as_deref().map(parse_wire_name);
    let request = SkillsRequest {
        query: filter.query,
        unused: filter.unused,
        agent: filter.agent,
        source: scan.source,
        r#where: filter.place,
        status: filter.status,
        mode: filter.mode,
        mismatches: filter.mismatches,
        conflicts: filter.conflicts.then_some(scan.skills),
        count_by: count_by
            .transpose()
            .unwrap_or_else(|error| refuse_arguments(format!("--count-by: {error}"))),
        sort: filter.sort,
        detail: answer.format.detail.unwrap_or_default(),
        ..SkillsRequest::default()
    };
    let cache = scope.desktop_usage_cache();
    CompactCall::local(scope, Operation::Scan, answer, time).run(
        &("skills", &request),
        |rt, ctx| {
            skill_studio_host::agent_reads::skills_answer(rt, ctx, &request, cache.as_deref())
        },
    )
}

/// Under an answer about skills asked for by name: the names that no skill
/// has, each with the one the user most likely meant.
fn not_installed(
    rt: &Runtime,
    ctx: &OpContext,
    asked: &[SkillName],
    known: impl Fn(&SkillName) -> bool,
    view: &text::View<'_>,
) -> String {
    let missing: Vec<SkillName> = asked.iter().filter(|name| !known(name)).cloned().collect();
    if missing.is_empty() {
        return String::new();
    }
    // The answer holds the skills asked for only.
    let every = ops::scan(rt, ctx, &ScanRequest::default()).ok();
    missing_names(every.as_ref(), &missing, view)
}

/// An answer, then the lines about missing skills as their own paragraph.
fn with_missing(answer: String, missing: &str) -> String {
    let gap = if answer.is_empty() || missing.is_empty() {
        ""
    } else {
        "\n"
    };
    answer + gap + missing
}

/// One line for each of `missing`, compared with `every` skill.
fn missing_names(
    every: Option<&Inventory>,
    missing: &[SkillName],
    view: &text::View<'_>,
) -> String {
    let mut out = String::new();
    for name in missing {
        let closest = every.and_then(|all| all.closest_skill(&name.0));
        if closest == Some(name.0.as_str()) {
            out.extend([
                &name.0,
                " is installed, but no copy matches this command.\n",
            ]);
            continue;
        }
        let state = if view.partial {
            " was not found in the folders that could be read."
        } else {
            " is not installed."
        };
        out.push_str(&name.0);
        out.push_str(state);
        if let Some(closest) = closest {
            out.extend([" Did you mean ", closest, "?"]);
        }
        out.push('\n');
    }
    out
}

fn run_status(
    scope: &ScopeArgs,
    cursor: Option<String>,
    format: FormatArgs,
    time: bool,
) -> ExitCode {
    let cache = scope.desktop_usage_cache();
    if format.is_compact() {
        let detail = format.detail.unwrap_or_default();
        let view = ViewArgs {
            cursor,
            ..ViewArgs::default()
        };
        let answer = AnswerArgs { view, format };
        return CompactCall::local(scope, Operation::Status, answer, time).run(
            &("overview", &detail),
            |rt, ctx| {
                // `status` reads this Mac only; `outdated` asks GitHub.
                let cache = cache.as_deref();
                skill_studio_host::agent_reads::overview_answer(rt, ctx, detail, cache, false)
            },
        );
    }
    let json = format.envelope(cursor.map(|_| "--cursor"));
    let rt = match build_runtime::<skill_studio_host::StatusReport>(scope, Operation::Status, json)
    {
        Ok(rt) => rt,
        Err(code) => return code,
    };
    let ctx = OpContext::uncancellable(CorrelationId(ulid::Ulid::generate().to_string()));
    let result =
        skill_studio_host::status_report(&rt, &ctx, scope.project_paths(), cache.as_deref());
    let envelope = ResultEnvelope::from_result(Operation::Status, &rt.scope, &ctx, result);
    let view = ViewRequest::default();
    finish_view(&envelope, &view, &(), json, time, |envelope| {
        output::print_data(envelope, None, |report, view| {
            status_text::status_text(report, !scope.project_paths().is_empty(), view)
        });
    })
}

fn run_show(scope: &ScopeArgs, skill: &str, answer: AnswerArgs, time: bool) -> ExitCode {
    let cache = scope.desktop_usage_cache();
    if answer.format.is_compact() {
        let detail = answer.format.detail.unwrap_or_default();
        return CompactCall {
            history: true,
            ..CompactCall::local(scope, Operation::Show, answer, time)
        }
        .run(&("skill", (skill, detail)), |rt, ctx| {
            skill_studio_host::agent_reads::skill_answer(rt, ctx, skill, detail, cache.as_deref())
        });
    }
    let (view, json) = answer.envelope(None);
    let rt = match build_runtime_history_read::<skill_studio_host::agent_reads::ShownSkill>(
        scope,
        Operation::Show,
        json,
    ) {
        Ok(rt) => rt,
        Err(code) => return code,
    };
    let ctx = OpContext::uncancellable(CorrelationId(ulid::Ulid::generate().to_string()));
    let result = skill_studio_host::agent_reads::show_skill(&rt, &ctx, skill, cache.as_deref());
    let envelope = ResultEnvelope::from_result(Operation::Show, &rt.scope, &ctx, result);
    finish_view(&envelope, &view, &skill, json, time, |envelope| {
        output::print_data(envelope, view.limit, |answer, view| {
            let undo = answer
                .skill
                .changes
                .iter()
                .filter_map(|change| change.undo.clone());
            let ids: Vec<EventId> = undo.map(EventId).collect();
            let effects = ops::undo_effects(&rt, &ids).unwrap_or_default();
            show_text::show_text(answer, &effects, view)
        });
    })
}

fn run_diagnose(
    scope: &ScopeArgs,
    skills: Vec<String>,
    timings: bool,
    view: &ViewRequest,
    json: bool,
    time: bool,
) -> ExitCode {
    let rt = match build_runtime::<skill_studio_core::dto::Diagnosis>(
        scope,
        Operation::Diagnose,
        json,
    ) {
        Ok(rt) => rt,
        Err(code) => return code,
    };
    let ctx = OpContext::uncancellable(CorrelationId(ulid::Ulid::generate().to_string()));
    let req = ScanRequest {
        skills: skills.into_iter().map(SkillName).collect(),
        timings,
        ..Default::default()
    };
    let result = ops::diagnose(&rt, &ctx, &req);
    let envelope = ResultEnvelope::from_result(Operation::Diagnose, &rt.scope, &ctx, result);
    finish_view(&envelope, view, &req, json, time, |envelope| {
        output::print_data(envelope, view.limit, |diagnosis, view| {
            let text = findings_text::diagnose_text(diagnosis, &req.skills, view);
            let missing = not_installed(
                &rt,
                &ctx,
                &req.skills,
                |name| diagnosis.checked().contains(name),
                view,
            );
            with_missing(text, &missing)
        });
    })
}

fn run_capabilities(
    scope: &ScopeArgs,
    harnesses: Vec<String>,
    observe: bool,
    tools: Vec<String>,
    json: bool,
    time: bool,
) -> ExitCode {
    let rt = match build_runtime::<skill_studio_core::harness::Capabilities>(
        scope,
        Operation::Capabilities,
        json,
    ) {
        Ok(rt) => rt,
        Err(code) => return code,
    };
    let ctx = OpContext::uncancellable(CorrelationId(ulid::Ulid::generate().to_string()));
    let harnesses = match harnesses
        .into_iter()
        .map(|h| AgentId::parse_harness(&h))
        .collect::<Result<Vec<_>, _>>()
    {
        Ok(harnesses) => harnesses,
        Err(err) => {
            let envelope = ResultEnvelope::<skill_studio_core::harness::Capabilities>::from_result(
                Operation::Capabilities,
                &rt.scope,
                &ctx,
                Err(err),
            );
            return finish(&envelope, json, time, |_| {});
        }
    };
    let req = CapabilitiesRequest {
        harnesses,
        observe,
        tools,
    };
    let result = ops::capabilities(&rt, &ctx, &req);
    let envelope = ResultEnvelope::from_result(Operation::Capabilities, &rt.scope, &ctx, result);
    finish(&envelope, json, time, |found| {
        output::print_data(found, None, machine_text::capabilities_text);
    })
}

fn run_harnesses(scope: &ScopeArgs, json: bool, time: bool) -> ExitCode {
    let rt = match build_runtime::<skill_studio_core::harness::HarnessReport>(
        scope,
        Operation::Harnesses,
        json,
    ) {
        Ok(rt) => rt,
        Err(code) => return code,
    };
    let ctx = OpContext::uncancellable(CorrelationId(ulid::Ulid::generate().to_string()));
    let result = ops::harnesses(&rt, &ctx, &HarnessesRequest {});
    let envelope = ResultEnvelope::from_result(Operation::Harnesses, &rt.scope, &ctx, result);
    finish(&envelope, json, time, |found| {
        output::print_data(found, None, machine_text::harnesses_text);
    })
}

fn run_preview_repair(scope: &ScopeArgs, copy: &str, json: bool, time: bool) -> ExitCode {
    let rt = match build_runtime::<skill_studio_core::dto::FrontmatterRepairPreview>(
        scope,
        Operation::PreviewFrontmatterRepair,
        json,
    ) {
        Ok(rt) => rt,
        Err(code) => return code,
    };
    let ctx = OpContext::uncancellable(CorrelationId(ulid::Ulid::generate().to_string()));
    let deployment_id = match copy_id(&rt, &ctx, copy) {
        Ok(id) => id,
        Err(err) => {
            let envelope =
                ResultEnvelope::<skill_studio_core::dto::FrontmatterRepairPreview>::from_result(
                    Operation::PreviewFrontmatterRepair,
                    &rt.scope,
                    &ctx,
                    Err(err),
                );
            return finish(&envelope, json, time, output::print_repair_preview_table);
        }
    };
    let req = RepairPreviewRequest { deployment_id };
    let result = ops::preview_frontmatter_repair(&rt, &ctx, &req);
    let envelope =
        ResultEnvelope::from_result(Operation::PreviewFrontmatterRepair, &rt.scope, &ctx, result);
    finish(&envelope, json, time, output::print_repair_preview_table)
}

fn run_apply_repair(scope: &ScopeArgs, preview_json: &PathBuf, json: bool, time: bool) -> ExitCode {
    let rt = match build_runtime_write::<skill_studio_core::dto::RepairOutcome>(
        scope,
        Operation::ApplyFrontmatterRepair,
        json,
    ) {
        Ok(rt) => rt,
        Err(code) => return code,
    };
    let ctx = OpContext::uncancellable(CorrelationId(ulid::Ulid::generate().to_string()));
    let preview = match std::fs::read_to_string(preview_json)
        .map_err(|e| skill_studio_core::CoreError::io(preview_json, e))
        .and_then(|text| {
            serde_json::from_str::<skill_studio_core::dto::FrontmatterRepairPreview>(&text).map_err(
                |e| {
                    skill_studio_core::CoreError::new(
                        skill_studio_core::ErrorCode::InvalidRequest,
                        format!("could not parse {}: {e}", preview_json.display()),
                    )
                },
            )
        }) {
        Ok(preview) => preview,
        Err(err) => {
            let envelope = ResultEnvelope::<skill_studio_core::dto::RepairOutcome>::from_result(
                Operation::ApplyFrontmatterRepair,
                &rt.scope,
                &ctx,
                Err(err),
            );
            return finish_change(&rt, &ctx, &envelope, json, time, receipts_text::repaired);
        }
    };
    let req = RepairApplyRequest {
        preview,
        mode: RepairApplyMode::ApplyFix,
    };
    let result = ops::apply_frontmatter_repair(&rt, &ctx, &req);
    let envelope =
        ResultEnvelope::from_result(Operation::ApplyFrontmatterRepair, &rt.scope, &ctx, result);
    finish_change(&rt, &ctx, &envelope, json, time, receipts_text::repaired)
}

/// `add`'s own flags, bundled so `run_add` stays under clippy's
/// argument-count lint.
struct AddArgs {
    source: String,
    method: AddMethod,
    harnesses: Vec<String>,
    copy: bool,
    project: Option<PathBuf>,
    name: Option<String>,
    trust: bool,
    allow_reported_source: bool,
}

/// The permission bits of a file read from disk, for `InstallFile::mode`;
/// `None` off Unix.
#[allow(clippy::unnecessary_wraps)] // `None` off Unix
fn unix_mode(metadata: &std::fs::Metadata) -> Option<u32> {
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        Some(metadata.permissions().mode() & 0o777)
    }
    #[cfg(not(unix))]
    {
        let _ = metadata;
        None
    }
}

/// Reads `dir` into the `InstallFile` list `InstallMethod::Copy` stages,
/// walking every subdirectory; each entry's `relative_path` is relative to
/// `dir` itself. `Dotagents`/`SkillsSh` never call this - their bytes come
/// from the CLI the core op shells out to.
fn read_skill_files(dir: &std::path::Path) -> std::io::Result<Vec<InstallFile>> {
    fn walk(
        root: &std::path::Path,
        dir: &std::path::Path,
        out: &mut Vec<InstallFile>,
    ) -> std::io::Result<()> {
        for entry in std::fs::read_dir(dir)? {
            let entry = entry?;
            let path = entry.path();
            // `DirEntry::file_type` is `lstat`-based and reports a symlink as
            // neither a file nor a directory, so a symlinked file would
            // silently drop out of the copy. `std::fs::metadata` follows the
            // link and reports what it points at.
            let metadata = std::fs::metadata(&path)?;
            if metadata.is_dir() {
                walk(root, &path, out)?;
            } else if metadata.is_file() {
                let contents = std::fs::read(&path)?;
                let relative_path = path.strip_prefix(root).unwrap_or(&path).to_path_buf();
                out.push(InstallFile {
                    relative_path,
                    contents,
                    mode: unix_mode(&metadata),
                });
            }
        }
        Ok(())
    }
    let mut out = Vec::new();
    walk(dir, dir, &mut out)?;
    Ok(out)
}

/// The one skill `add` installs, as the MCP `install` request.
fn add_request(args: AddArgs, write: WriteArgs) -> Result<InstallSkillsRequest, CoreError> {
    let method: InstallMethod = args.method.into();
    let copies = matches!(method, InstallMethod::Copy);
    // `dotagents`/`skills-sh` shell out to `npx skills add`, which always
    // installs under the repo's own skill slug; a derived `--name` (the
    // repo's last path segment) names the wrong folder for a multi-skill or
    // differently named repo, so the CLI requires the caller to say the
    // slug. `copy` has no such mismatch: its name is the folder it copies.
    if args.name.is_none() && !copies {
        return Err(CoreError::new(
            skill_studio_core::ErrorCode::InvalidRequest,
            "--name is required for --method dotagents or skills-sh: it is the skill slug the repo publishes",
        ));
    }
    let name = args.name.unwrap_or_else(|| {
        std::path::Path::new(&args.source)
            .file_name()
            .map_or_else(|| args.source.clone(), |n| n.to_string_lossy().into_owned())
    });
    let agents = parse_agents(&args.harnesses)?;
    let (source, files) = if copies {
        std::fs::canonicalize(&args.source)
            .and_then(|path| {
                Ok((
                    path.to_string_lossy().into_owned(),
                    read_skill_files(&path)?,
                ))
            })
            .map_err(|error| CoreError::io(&args.source, error))?
    } else {
        (args.source, Vec::new())
    };
    Ok(InstallSkillsRequest {
        skill: Some(name),
        source: Some(source),
        agents,
        project_path: args.project,
        method: Some(method),
        files,
        link_mode: if args.copy {
            InstallLinkMode::Copy
        } else {
            InstallLinkMode::Link
        },
        trust_confirmed: args.trust,
        allow_reported_source: args.allow_reported_source,
        dry_run: write.dry_run,
        detail: write.format.detail.unwrap_or_default(),
        ..InstallSkillsRequest::default()
    })
}

fn parse_agents(agents: &[String]) -> Result<Vec<AgentId>, CoreError> {
    agents.iter().map(|id| AgentId::parse_harness(id)).collect()
}

/// Installs one skill by `Copy`, `Dotagents`, or `SkillsSh`. In text and the
/// envelope, `NeedsTrust` is a non-error outcome, not an exit failure - the
/// caller retries with `--trust` once it confirms.
fn run_add(scope: &ScopeArgs, args: AddArgs, write: WriteArgs, time: bool) -> ExitCode {
    let project = args.project.clone();
    let request = add_request(args, write);
    if write.format.is_compact() {
        return CompactCall {
            project: project.as_deref(),
            ..CompactCall::write(scope, Operation::Install, write, time)
        }
        .install(request);
    }
    let json = write.envelope(None);
    let rt = match build_runtime_write_with_project::<skill_studio_core::dto::InstallOutcome>(
        scope,
        Operation::Install,
        json,
        project.as_deref(),
    ) {
        Ok(rt) => rt,
        Err(code) => return code,
    };
    let ctx = OpContext::uncancellable(CorrelationId(ulid::Ulid::generate().to_string()));
    let result = match request.and_then(|request| request.single(&rt)) {
        Ok(request) => ops::install(&rt, &ctx, &request),
        Err(error) => {
            return early_error::<skill_studio_core::dto::InstallOutcome>(
                Operation::Install,
                &rt.scope,
                &ctx,
                error,
                json,
                time,
            )
        }
    };
    let envelope = ResultEnvelope::from_result(Operation::Install, &rt.scope, &ctx, result);
    let exit = finish_change(&rt, &ctx, &envelope, json, time, receipts_text::installed);
    say_how_to_allow(json, &envelope.errors);
    exit
}

/// After a `reported_source` error, the command that installs or updates
/// anyway.
fn say_how_to_allow(json: bool, errors: &[skill_studio_core::error::ErrorEntry]) {
    let reported = |error: &skill_studio_core::error::ErrorEntry| {
        error.code == skill_studio_core::ErrorCode::ReportedSource
    };
    if !json && errors.iter().any(reported) {
        eprintln!(
            "If you are sure it is safe: {}",
            text::rerun_with("--allow-reported-source")
        );
    }
}

fn run_fix(
    scope: &ScopeArgs,
    skills: Vec<String>,
    all: bool,
    write: WriteArgs,
    time: bool,
) -> ExitCode {
    if write.format.is_compact() {
        let request = FixRequest {
            skills,
            all,
            detail: write.format.detail.unwrap_or_default(),
            dry_run: write.dry_run,
        };
        return CompactCall::write(scope, Operation::FixSkill, write, time)
            .apply(&request, skill_writes::fix);
    }
    let json = write.envelope(all.then_some("--all"));
    let skill = only_skill(skills).unwrap_or_default();
    let rt = match build_runtime_write::<skill_studio_core::dto::FixSkillOutcome>(
        scope,
        Operation::FixSkill,
        json,
    ) {
        Ok(rt) => rt,
        Err(code) => return code,
    };
    let ctx = OpContext::uncancellable(CorrelationId(ulid::Ulid::generate().to_string()));
    let req = skill_studio_core::dto::FixSkillRequest {
        skill: SkillName(skill),
        deployment_id: None,
    };
    let result = ops::fix_skill(&rt, &ctx, &req);
    let envelope = ResultEnvelope::from_result(Operation::FixSkill, &rt.scope, &ctx, result);
    finish_change(&rt, &ctx, &envelope, json, time, receipts_text::fixed)
}

/// Reads one scope's saved install preference, via
/// `ops::install_preferences`. A read: it never writes the preference back,
/// which only a completed `add` does.
fn run_install_preferences(
    scope: &ScopeArgs,
    project_path: Option<PathBuf>,
    json: bool,
    time: bool,
) -> ExitCode {
    let rt = match build_runtime::<skill_studio_core::dto::InstallPreferences>(
        scope,
        Operation::InstallPreferences,
        json,
    ) {
        Ok(rt) => rt,
        Err(code) => return code,
    };
    let ctx = OpContext::uncancellable(CorrelationId(ulid::Ulid::generate().to_string()));
    let req = InstallPreferencesRequest {
        scope: match project_path {
            Some(project) => RootScope::Project(ProjectRef(project)),
            None => RootScope::Global,
        },
    };
    let result = ops::install_preferences(&rt, &ctx, &req.scope);
    let envelope =
        ResultEnvelope::from_result(Operation::InstallPreferences, &rt.scope, &ctx, result);
    finish(&envelope, json, time, |saved| {
        output::print_data(saved, None, machine_text::install_preferences_text);
    })
}

fn run_diagnose_conflict(
    scope: &ScopeArgs,
    skill: Option<&str>,
    view: &ViewRequest,
    json: bool,
    time: bool,
) -> ExitCode {
    let rt = match build_runtime::<skill_studio_core::dto::ConflictReport>(
        scope,
        Operation::DiagnoseConflict,
        json,
    ) {
        Ok(rt) => rt,
        Err(code) => return code,
    };
    let ctx = OpContext::uncancellable(CorrelationId(ulid::Ulid::generate().to_string()));
    let req = skill_studio_core::dto::DiagnoseConflictRequest {
        skills: skill
            .map(|name| SkillName(name.to_owned()))
            .into_iter()
            .collect(),
    };
    let result = ops::diagnose_conflict(&rt, &ctx, &req);
    let envelope =
        ResultEnvelope::from_result(Operation::DiagnoseConflict, &rt.scope, &ctx, result);
    finish_view(&envelope, view, &req, json, time, |envelope| {
        output::print_data(envelope, view.limit, |report, view| {
            findings_text::conflicts_text(report, skill, view)
        });
    })
}

/// Refuses `--limit` for a command whose text prints every row.
fn limit_needs_json(command: &str, limit: Option<usize>, json: bool) {
    if limit.is_some() && !json {
        <Cli as clap::CommandFactory>::command()
            .error(
                clap::error::ErrorKind::MissingRequiredArgument,
                format!("{command} takes --limit only with --json"),
            )
            .exit();
    }
}

fn run_doctor(scope: &ScopeArgs, view: &ViewRequest, json: bool, time: bool) -> ExitCode {
    limit_needs_json("doctor", view.limit, json);
    let rt =
        match build_runtime::<skill_studio_core::dto::DoctorReport>(scope, Operation::Doctor, json)
        {
            Ok(rt) => rt,
            Err(code) => return code,
        };
    let ctx = OpContext::uncancellable(CorrelationId(ulid::Ulid::generate().to_string()));
    let result = ops::doctor(&rt, &ctx, &skill_studio_core::dto::DoctorRequest::default());
    let envelope = ResultEnvelope::from_result(Operation::Doctor, &rt.scope, &ctx, result);
    finish_view(
        &envelope,
        view,
        &(),
        json,
        time,
        output::print_doctor_report_table,
    )
}

/// Changes `events` prints as text when the user gives no `--limit`.
const TEXT_EVENTS: u32 = 10;

fn run_events(scope: &ScopeArgs, filter: EventsArgs, format: FormatArgs, time: bool) -> ExitCode {
    if format.is_compact() {
        let request = HistoryRequest {
            since: filter.since.map(|time| time.text),
            until: filter.until.map(|time| time.text),
            skill: filter.skill,
            check_drift: filter.check_drift,
            limit: filter.limit.and_then(|limit| usize::try_from(limit).ok()),
            cursor: filter.cursor,
            detail: format.detail.unwrap_or_default(),
        };
        // The request pages itself: its cursor is the oldest change shown.
        let answer = AnswerArgs {
            view: ViewArgs::default(),
            format,
        };
        return CompactCall {
            history: true,
            ..CompactCall::local(scope, Operation::ListEvents, answer, time)
        }
        .run(&("history", &request), |rt, ctx| {
            skill_studio_host::agent_report_reads::history_answer(rt, ctx, &request)
        });
    }
    let compact_only = (filter.since.map(|_| "--since")).or(filter.until.map(|_| "--until"));
    let json = format.envelope(compact_only);
    let limit = filter.limit.unwrap_or_default();
    let check_drift = filter.check_drift;
    // `list_events` only ever opens `HistoryAccess::ReadIfExists`, but it
    // still needs the real `SqliteHistoryOpener` (not `build_runtime`'s
    // no-op history) to see rows a prior `apply-repair`/`restore` wrote.
    let rt = match build_runtime_write::<Vec<skill_studio_core::dto::EventDto>>(
        scope,
        Operation::ListEvents,
        json,
    ) {
        Ok(rt) => rt,
        Err(code) => return code,
    };
    let ctx = OpContext::uncancellable(CorrelationId(ulid::Ulid::generate().to_string()));
    // Text shows a short list, and reads one row more to know if there are
    // older changes. JSON keeps the core's default number.
    let rows = match (json, limit) {
        (false, 0) => TEXT_EVENTS,
        _ => limit,
    };
    let is_older = filter.cursor.is_some();
    let mut again = String::new();
    if let Some(skill) = &filter.skill {
        again = format!(" {}", text::shell_word(skill));
    }
    if check_drift {
        again.push_str(" --check-drift");
    }
    let req = ListEventsRequest {
        skill: filter.skill.map(SkillName),
        limit: if json { limit } else { rows.saturating_add(1) },
        after: filter.cursor.map(EventId),
        check_drift,
    };
    let result = ops::list_events(&rt, &ctx, &req);
    let envelope = ResultEnvelope::from_result(Operation::ListEvents, &rt.scope, &ctx, result);
    finish(&envelope, json, time, |envelope| {
        output::print_data(envelope, usize::try_from(rows).ok(), |data, view| {
            let ids = data.iter().map(|event| &event.id);
            let effects = ops::undo_effects(&rt, ids).unwrap_or_default();
            lists_text::events_text(data, &effects, is_older, &again, view)
        });
    })
}

fn run_restore(
    scope: &ScopeArgs,
    event_id: String,
    force: bool,
    write: WriteArgs,
    time: bool,
) -> ExitCode {
    if write.format.is_compact() {
        return run_compact_undo(scope, force, write, time, |_, _| Ok(event_id));
    }
    let json = write.envelope(None);
    let rt = match build_runtime_write::<skill_studio_core::dto::RestoreOutcome>(
        scope,
        Operation::RestoreEvent,
        json,
    ) {
        Ok(rt) => rt,
        Err(code) => return code,
    };
    let ctx = OpContext::uncancellable(CorrelationId(ulid::Ulid::generate().to_string()));
    let req = RestoreRequest {
        event_id: EventId(event_id),
        force,
    };
    let result = ops::restore_event(&rt, &ctx, &req);
    let envelope = ResultEnvelope::from_result(Operation::RestoreEvent, &rt.scope, &ctx, result);
    finish_restore(&rt, &ctx, &envelope, json, time)
}

/// Reverses the change or the whole command that `event_id` names, or else everything the last
/// command changed. A change of a park or unpark of several skills reverses all of them.
/// Automatic rows and already-reverted rows do not select an older change over a newer user
/// action without an inverse. A failed run that changed nothing is passed over.
fn run_undo(
    scope: &ScopeArgs,
    event_id: Option<String>,
    force: bool,
    write: WriteArgs,
    time: bool,
) -> ExitCode {
    if write.format.is_compact() {
        return run_compact_undo(scope, force, write, time, |rt, ctx| {
            let id = match event_id {
                Some(handle) if handle.contains(',') => return Ok(handle),
                Some(id) => EventId(id),
                None => latest_undo_request(rt, ctx, force)?.event_id,
            };
            let group = ops::undo_group(rt, &id)?;
            Ok(undo_handle(&group).unwrap_or(id.0))
        });
    }
    let several = event_id.as_ref().is_some_and(|id| id.contains(','));
    let json = write.envelope(several.then_some("An undo that names several changes"));
    let rt = match build_runtime_write::<skill_studio_core::dto::RestoreOutcome>(
        scope,
        Operation::RestoreEvent,
        json,
    ) {
        Ok(rt) => rt,
        Err(code) => return code,
    };
    let ctx = OpContext::uncancellable(CorrelationId(ulid::Ulid::generate().to_string()));
    let result = ops::restore_event_and_batch(&rt, &ctx, || match event_id {
        Some(id) => Ok(RestoreRequest {
            event_id: EventId(id),
            force,
        }),
        None => latest_undo_request(&rt, &ctx, force),
    });
    let envelope = ResultEnvelope::from_result(Operation::RestoreEvent, &rt.scope, &ctx, result);
    finish_restore(&rt, &ctx, &envelope, json, time)
}

/// The MCP `undo` answer for the handle that `handle` finds.
fn run_compact_undo(
    scope: &ScopeArgs,
    force: bool,
    write: WriteArgs,
    time: bool,
    handle: impl FnOnce(&Runtime, &OpContext) -> Result<String, skill_studio_core::CoreError>,
) -> ExitCode {
    let request = UndoRequest {
        project_path: None,
        handle: String::new(),
        force,
        detail: write.format.detail.unwrap_or_default(),
        dry_run: write.dry_run,
    };
    CompactCall::write(scope, Operation::RestoreEvent, write, time).apply(
        &request,
        |rt, ctx, request| {
            let handle = handle(rt, ctx)?;
            let request = UndoRequest {
                handle,
                ..request.clone()
            };
            writes::undo(rt, ctx, &request)
        },
    )
}

fn latest_undo_request(
    rt: &Runtime,
    ctx: &OpContext,
    force: bool,
) -> Result<RestoreRequest, skill_studio_core::CoreError> {
    let mut after = None;
    loop {
        let list_req = ListEventsRequest {
            skill: None,
            limit: ops::DEFAULT_EVENT_LIMIT,
            after,
            check_drift: false,
        };
        let events = ops::list_events(rt, ctx, &list_req)?;
        let page_len = events.len();
        let last_id = events.last().map(|event| event.id.clone());
        // When an unfinished run left nothing to undo, the last change is an older one.
        let changed_nothing = |event: &skill_studio_core::dto::EventDto| {
            matches!(event.status.as_str(), "failed" | "interrupted")
                && event.restore == skill_studio_core::dto::RestoreCapability::NoInverse
        };
        let mut changes = events.into_iter().filter(|event| !changed_nothing(event));
        if let Some(found) = changes.find(|event| {
            use skill_studio_core::dto::RestoreCapability;
            use skill_studio_core::events::EventKind;
            let kind = EventKind::parse(&event.kind);
            !kind.is_some_and(EventKind::is_automatic)
                && !matches!(
                    (kind, &event.restore),
                    (
                        _,
                        RestoreCapability::Reverted { .. }
                            | RestoreCapability::BackupExpired {
                                reverted_by: Some(_)
                            }
                    ) | (Some(EventKind::Park), RestoreCapability::NoInverse)
                )
        }) {
            return Ok(RestoreRequest {
                event_id: ops::undo_whole(rt, &found.id)?.code,
                force,
            });
        }
        if (page_len as u32) < ops::DEFAULT_EVENT_LIMIT {
            return Err(skill_studio_core::CoreError::new(
                skill_studio_core::ErrorCode::NotFound,
                "This scope has no Activity change to undo.",
            ));
        }
        after = last_id;
    }
}

/// Which command a skill name is being matched for: each one accepts a
/// different kind of copy, so the name matches only copies the command can
/// act on.
#[derive(Clone, Copy)]
enum TargetKind<'a> {
    Park,
    InProject(&'a AgentId, &'a std::path::Path),
    TurnOff(&'a AgentId),
    TurnOn(&'a AgentId),
    Unpark,
    Remove,
    Split,
}

impl TargetKind<'_> {
    fn candidates<'s>(
        self,
        rt: &Runtime,
        skill: &'s skill_studio_core::dto::InstalledSkillDto,
    ) -> Vec<&'s skill_studio_core::dto::DeploymentDto> {
        use skill_studio_core::identity::RootKind;
        use skill_studio_core::ops_agent_off::{copies_in_repo, copies_to_switch};
        match self {
            TargetKind::InProject(agent, project) => {
                let in_repo = copies_in_repo(rt, skill, agent, None, project);
                if let Some(copies) = in_repo.ok().filter(|copies| !copies.is_empty()) {
                    return copies;
                }
                copies_to_switch(rt, skill, agent, true)
                    .into_iter()
                    .filter(|d| {
                        d.root.scope == skill_studio_core::identity::RootScope::Global
                            && d.plugin.is_none()
                    })
                    .take(1)
                    .collect()
            }
            TargetKind::Park => skill.park_candidates(true),
            TargetKind::TurnOff(agent) => copies_to_switch(rt, skill, agent, true),
            TargetKind::TurnOn(agent) => copies_to_switch(rt, skill, agent, false),
            TargetKind::Remove => skill.remove_candidates(),
            TargetKind::Unpark => skill
                .deployments
                .iter()
                .filter(|copy| copy.root.kind == RootKind::Parked)
                .collect(),
            TargetKind::Split => skill
                .deployments
                .iter()
                .filter(|copy| is_shared_folder_copy(copy))
                .collect(),
        }
    }

    fn past_tense(self) -> &'static str {
        match self {
            TargetKind::Park => "parked",
            TargetKind::InProject(..) => "switched in this repo",
            TargetKind::TurnOff(_) => "turned off",
            TargetKind::TurnOn(_) => "turned on",
            TargetKind::Unpark => "unparked",
            TargetKind::Remove => "removed",
            TargetKind::Split => "split",
        }
    }
}

/// The full ID of the copy that `--ref` names, by its ref or its full ID.
fn copy_id(rt: &Runtime, ctx: &OpContext, input: &str) -> Result<DeploymentId, CoreError> {
    if !looks_like_copy_ref(input) {
        return DeploymentId::parse(input);
    }
    let every = ScanRequest {
        timings: false,
        ..Default::default()
    };
    let inventory = ops::scan(rt, ctx, &every)?;
    resolve_copy(&inventory, input).map(|(_, copy)| copy.id.clone())
}

/// Turns `--ref`, or a skill name, into the id of the one copy to act on.
/// A name that matches more than one copy is an `ambiguous_target` error
/// whose message lists each match's path and ref.
fn resolve_target(
    rt: &Runtime,
    ctx: &OpContext,
    target: &TargetArgs,
    kind: TargetKind<'_>,
) -> Result<DeploymentId, skill_studio_core::CoreError> {
    resolve_copies(rt, ctx, target, kind).map(|(first, _)| first)
}

/// [`resolve_target`], and whether the name stands for more copies than that
/// one. Only Unpark takes several: it turns on every parked copy.
fn resolve_copies(
    rt: &Runtime,
    ctx: &OpContext,
    target: &TargetArgs,
    kind: TargetKind<'_>,
) -> Result<(DeploymentId, bool), skill_studio_core::CoreError> {
    let _folder_guard = rt.ports.history.guard_read_data_folder()?;
    if let Some(copy) = &target.copy {
        return Ok((copy_id(rt, ctx, copy)?, false));
    }
    let name = target.skill.as_deref().unwrap_or_default();
    let inventory = ops::scan(
        rt,
        ctx,
        &ScanRequest {
            skills: vec![SkillName(name.to_string())],
            timings: false,
            ..Default::default()
        },
    )?;
    let Some(skill) = inventory.skills.iter().find(|skill| skill.name.0 == name) else {
        return Err(skill_studio_core::missing_skill::missing_skill(
            rt, ctx, name,
        ));
    };
    if let TargetKind::InProject(agent, project) = kind {
        use skill_studio_core::ops_agent_off::{check_home_agent, copies_in_repo};
        if copies_in_repo(rt, skill, agent, None, project)?.is_empty() {
            check_home_agent(rt, agent)?;
        }
    }
    let matches = kind.candidates(rt, skill);
    if matches.is_empty() && matches!(kind, TargetKind::Park | TargetKind::TurnOff(_)) {
        if let Some(plugin) = skill.deployments.iter().find(|d| d.plugin.is_some()) {
            return Err(skill_studio_core::CoreError::new(
                skill_studio_core::ErrorCode::Unsupported,
                format!(
                    "a plugin copy cannot be {}; turn it off with /plugin in the agent",
                    kind.past_tense()
                ),
            )
            .at(&plugin.path));
        }
    }
    match matches.as_slice() {
        [] if matches!(kind, TargetKind::Remove) => Err(skill.remove_refusal()),
        [] => Err(skill_studio_core::CoreError::new(
            skill_studio_core::ErrorCode::InvalidRequest,
            format!("{name} has no copy that can be {}.", kind.past_tense()),
        )),
        [only] => Ok((only.id.clone(), false)),
        [first, ..] if matches!(kind, TargetKind::Unpark) => Ok((first.id.clone(), true)),
        several => {
            let mut message =
                format!("{name} has more than one copy. Pass --ref with one of these refs:");
            for deployment in several {
                message.push_str("\n  ");
                message.push_str(&deployment.path.display().to_string());
                message.push_str("  ref ");
                message.push_str(&copy_ref(&deployment.id));
            }
            Err(skill_studio_core::CoreError::new(
                skill_studio_core::ErrorCode::AmbiguousTarget,
                message,
            ))
        }
    }
}

/// Takes a mutable deployment off disk, via `ops::remove`.
fn run_remove(
    scope: &ScopeArgs,
    target: BatchTargets,
    place: Option<String>,
    write: WriteArgs,
    time: bool,
) -> ExitCode {
    if write.format.is_compact() {
        let request = RemoveSkillsRequest {
            skills: target.skills(),
            r#where: place,
            detail: write.format.detail.unwrap_or_default(),
            dry_run: write.dry_run,
        };
        return CompactCall::write(scope, Operation::Remove, write, time)
            .apply(&request, writes::remove);
    }
    let json = write.envelope(place.map(|_| "--where"));
    let target = &target.one();
    let rt = match build_runtime_write::<skill_studio_core::dto::RemoveOutcome>(
        scope,
        Operation::Remove,
        json,
    ) {
        Ok(rt) => rt,
        Err(code) => return code,
    };
    let ctx = OpContext::uncancellable(CorrelationId(ulid::Ulid::generate().to_string()));
    let result = ops::remove_with_request(&rt, &ctx, || {
        let deployment_id = resolve_target(&rt, &ctx, target, TargetKind::Remove)?;
        Ok(skill_studio_core::dto::RemoveRequest { deployment_id })
    });
    let envelope = ResultEnvelope::from_result(Operation::Remove, &rt.scope, &ctx, result);
    finish_change(&rt, &ctx, &envelope, json, time, receipts_text::removed)
}

fn run_park_targets(
    scope: &ScopeArgs,
    target: BatchTargets,
    write: WriteArgs,
    time: bool,
) -> ExitCode {
    if write.format.is_compact() {
        let request = SkillsWriteRequest {
            skills: target.skills(),
            detail: write.format.detail.unwrap_or_default(),
            dry_run: write.dry_run,
        };
        return CompactCall::write(scope, Operation::Park, write, time)
            .apply(&request, writes::park);
    }
    let json = write.envelope(None);
    if target.skills.len() <= 1 {
        return run_park(
            scope,
            &TargetArgs {
                skill: target.skills.first().cloned(),
                copy: target.copy.clone(),
            },
            json,
            time,
        );
    }
    let rt = match build_runtime_write::<skill_studio_core::dto::BatchParkOutcome>(
        scope,
        Operation::Park,
        json,
    ) {
        Ok(rt) => rt,
        Err(code) => return code,
    };
    let ctx = OpContext::uncancellable(CorrelationId(ulid::Ulid::generate().to_string()));
    let result = ops::park_batch(
        &rt,
        &ctx,
        &skill_studio_core::dto::BatchParkRequest {
            skills: target.skills.iter().cloned().map(SkillName).collect(),
        },
    );
    if let Ok(outcome) = &result {
        for item in &outcome.items {
            for warning in &item.warnings {
                eprintln!("warning: {warning}");
            }
        }
    }
    let envelope = ResultEnvelope::from_result(Operation::Park, &rt.scope, &ctx, result);
    finish_change(
        &rt,
        &ctx,
        &envelope,
        json,
        time,
        receipts_text::parked_batch,
    )
}

/// Moves one real copy to the parked root, via `ops::park`.
fn run_park(scope: &ScopeArgs, target: &TargetArgs, json: bool, time: bool) -> ExitCode {
    let rt = match build_runtime_write::<skill_studio_core::dto::ParkOutcome>(
        scope,
        Operation::Park,
        json,
    ) {
        Ok(rt) => rt,
        Err(code) => return code,
    };
    let ctx = OpContext::uncancellable(CorrelationId(ulid::Ulid::generate().to_string()));
    let result = ops::park_with_git_warning(&rt, &ctx, || {
        resolve_target(&rt, &ctx, target, TargetKind::Park)
    });
    if let Ok(outcome) = &result {
        for warning in &outcome.warnings {
            eprintln!("warning: {warning}");
        }
    }
    let envelope = ResultEnvelope::from_result(Operation::Park, &rt.scope, &ctx, result);
    finish_change(&rt, &ctx, &envelope, json, time, receipts_text::parked)
}

/// Splits a shared copy into one copy per agent, via `ops::split`.
fn run_split(
    scope: &ScopeArgs,
    target: BatchTargets,
    harnesses: &[String],
    write: WriteArgs,
    time: bool,
) -> ExitCode {
    if write.format.is_compact() {
        if !harnesses.is_empty() {
            refuse_arguments(
                "--agent requires the text or --json=full: compact --json gives every agent that reads the skill its own copy",
            );
        }
        let request = SplitSkillsRequest {
            skills: target.skills(),
            detail: write.format.detail.unwrap_or_default(),
            dry_run: write.dry_run,
        };
        return CompactCall::write(scope, Operation::Split, write, time)
            .apply(&request, skill_writes::split);
    }
    let json = write.envelope(None);
    if harnesses.is_empty() {
        refuse_arguments("Name each agent that keeps the skill with --agent, or use compact --json to keep it for every agent that reads it");
    }
    let target = target.one();
    let rt = match build_runtime_write::<skill_studio_core::dto::SplitOutcome>(
        scope,
        Operation::Split,
        json,
    ) {
        Ok(rt) => rt,
        Err(code) => return code,
    };
    let ctx = OpContext::uncancellable(CorrelationId(ulid::Ulid::generate().to_string()));
    let parsed = resolve_target(&rt, &ctx, &target, TargetKind::Split).and_then(|deployment_id| {
        let harnesses = harnesses
            .iter()
            .map(|raw| AgentId::parse_harness(raw))
            .collect::<Result<Vec<_>, _>>()?;
        Ok(skill_studio_core::dto::SplitRequest {
            deployment_id,
            harnesses,
        })
    });
    let result = parsed.and_then(|req| ops::split(&rt, &ctx, &req));
    let envelope = ResultEnvelope::from_result(Operation::Split, &rt.scope, &ctx, result);
    finish_change(&rt, &ctx, &envelope, json, time, receipts_text::split)
}

fn run_unpark_targets(
    scope: &ScopeArgs,
    target: BatchTargets,
    write: WriteArgs,
    time: bool,
) -> ExitCode {
    if write.format.is_compact() {
        let request = SkillsWriteRequest {
            skills: target.skills(),
            detail: write.format.detail.unwrap_or_default(),
            dry_run: write.dry_run,
        };
        return CompactCall::write(scope, Operation::Unpark, write, time)
            .apply(&request, writes::unpark);
    }
    let json = write.envelope(None);
    if target.skills.len() <= 1 {
        let one = TargetArgs {
            skill: target.skills.first().cloned(),
            copy: target.copy.clone(),
        };
        if let Some(code) = run_unpark(scope, &one, json, time) {
            return code;
        }
    }
    let rt = match build_runtime_write::<skill_studio_core::dto::BatchUnparkOutcome>(
        scope,
        Operation::Unpark,
        json,
    ) {
        Ok(rt) => rt,
        Err(code) => return code,
    };
    let ctx = OpContext::uncancellable(CorrelationId(ulid::Ulid::generate().to_string()));
    let result = ops::unpark_batch(
        &rt,
        &ctx,
        &skill_studio_core::dto::BatchParkRequest {
            skills: target.skills.iter().cloned().map(SkillName).collect(),
        },
    );
    let envelope = ResultEnvelope::from_result(Operation::Unpark, &rt.scope, &ctx, result);
    finish_change(
        &rt,
        &ctx,
        &envelope,
        json,
        time,
        receipts_text::unparked_batch,
    )
}

/// Moves one parked copy back where it came from, via `ops::unpark`. Answers
/// `None` and moves nothing when the name has several parked copies.
fn run_unpark(scope: &ScopeArgs, target: &TargetArgs, json: bool, time: bool) -> Option<ExitCode> {
    let rt = match build_runtime_write::<skill_studio_core::dto::UnparkOutcome>(
        scope,
        Operation::Unpark,
        json,
    ) {
        Ok(rt) => rt,
        Err(code) => return Some(code),
    };
    let ctx = OpContext::uncancellable(CorrelationId(ulid::Ulid::generate().to_string()));
    let copies = resolve_copies(&rt, &ctx, target, TargetKind::Unpark);
    if matches!(copies, Ok((_, true))) {
        return None;
    }
    let result = ops::unpark_with_request(&rt, &ctx, || {
        let (deployment_id, _) = copies?;
        Ok(UnparkRequest { deployment_id })
    });
    let envelope = ResultEnvelope::from_result(Operation::Unpark, &rt.scope, &ctx, result);
    Some(finish_change(
        &rt,
        &ctx,
        &envelope,
        json,
        time,
        receipts_text::unparked,
    ))
}

/// Counts each skill's uses over the last `days` days, via
/// [`skill_studio_host::usage_report`]. Reads the desktop app's use cache
/// only for the real home, and never writes it.
fn run_usage(scope: &ScopeArgs, args: UsageArgs, answer: AnswerArgs, time: bool) -> ExitCode {
    let projects = scope.project_paths();
    if answer.format.is_compact() {
        if args.top.is_some() {
            refuse_arguments("--top needs text or --json=full; --limit prints the first N rows");
        }
        // Comparing agents reads every project in the scope.
        let project = match projects {
            _ if args.compare => None,
            [] => None,
            [project] => Some(project.clone()),
            _ => refuse_arguments(
                "compact --json counts uses in one --project; use --json=full for several, \
                 or --by project for one row each",
            ),
        };
        let cache = scope.desktop_usage_cache();
        let request = args.request(project, answer.format.detail.unwrap_or_default());
        return CompactCall::local(scope, Operation::SkillUsage, answer, time).run(
            &("usage", &request),
            |rt, ctx| {
                skill_studio_host::agent_report_reads::usage_answer(
                    rt,
                    ctx,
                    &request,
                    cache.as_deref(),
                )
            },
        );
    }
    let compact_only = [
        (args.by.is_some(), "--by"),
        (args.include_zero, "--include-zero"),
        (args.sessions, "--sessions"),
        (
            args.skill.is_some() && !args.compare,
            "Naming a skill without --compare",
        ),
    ];
    let compact_only = compact_only.iter().find(|(given, _)| *given);
    let (view, json) = answer.envelope(compact_only.map(|(_, flag)| *flag));
    let days = args.days.unwrap_or(skill_studio_host::DEFAULT_USAGE_DAYS);
    if args.compare {
        let request = UsageRequest {
            days: Some(days),
            ..args.request(None, AnswerDetail::default())
        };
        return run_usage_compare(scope, &request, &view, json, time);
    }
    let filter = skill_studio_host::UsageFilter {
        harness: args.agent.map(|agent| agent.to_string()),
        projects: projects.to_vec(),
        since: args.since.map(|time| time.at),
        until: args.until.map(|time| time.at),
        top: args.top,
    };
    run_usage_counts(scope, days, &view, json, time, &filter)
}

fn run_usage_counts(
    scope: &ScopeArgs,
    days: u32,
    view: &ViewRequest,
    json: bool,
    time: bool,
    filter: &skill_studio_host::UsageFilter,
) -> ExitCode {
    let rt =
        match build_runtime::<skill_studio_host::UsageReport>(scope, Operation::SkillUsage, json) {
            Ok(rt) => rt,
            Err(code) => return code,
        };
    let ctx = OpContext::uncancellable(CorrelationId(ulid::Ulid::generate().to_string()));
    let cache = scope.desktop_usage_cache();
    let clock = rt.ports.clock.as_ref();
    let started = std::time::Duration::ZERO;
    let mut steps = vec![skill_studio_core::timing::step(
        clock,
        "scope_resolution",
        started,
    )];
    let scan_start = clock.monotonic();
    let now = chrono::Utc::now();
    let result = filter
        .checked_window(days, now)
        .map_err(|message| {
            skill_studio_core::CoreError::new(skill_studio_core::ErrorCode::InvalidRequest, message)
        })
        .and_then(|filter| {
            ops::scan_for_usage_counts(&rt, &ctx).map(|inventory| (filter, inventory))
        })
        .map(|(filter, inventory)| {
            steps.push(skill_studio_core::timing::step(
                clock,
                "installed_scan",
                scan_start,
            ));
            let step_start = clock.monotonic();
            let mut usage = skill_studio_host::SkillUsage::open(cache.as_deref());
            steps.push(skill_studio_core::timing::step(
                clock,
                "usage_cache_load",
                step_start,
            ));
            let step_start = clock.monotonic();
            let report = usage.report_for_runtime(&rt, &inventory, days, now, &filter);
            steps.push(skill_studio_core::timing::step(
                clock,
                "history_refresh_and_tally",
                step_start,
            ));
            report
        });
    ctx.record_timing(skill_studio_core::timing::op_timing(
        clock,
        "skill_usage",
        started,
        steps,
    ));
    let envelope = ResultEnvelope::from_result(Operation::SkillUsage, &rt.scope, &ctx, result);
    finish_view(&envelope, view, &(days, filter), json, time, |envelope| {
        output::print_data(envelope, view.limit, |data, view| {
            lists_text::usage_text(data, days, filter.top.is_some(), view)
        });
    })
}

/// Compares each skill across agents, via
/// [`skill_studio_host::agent_reads::usage_compare_answer`]. `filters` are
/// the agent that uses it, the agent that does not, and the skill.
fn run_usage_compare(
    scope: &ScopeArgs,
    request: &UsageRequest,
    view: &ViewRequest,
    json: bool,
    time: bool,
) -> ExitCode {
    use skill_studio_core::agent::usage::UsageAnswer;
    let rt = match build_runtime::<UsageAnswer>(scope, Operation::SkillUsage, json) {
        Ok(rt) => rt,
        Err(code) => return code,
    };
    let ctx = OpContext::uncancellable(CorrelationId(ulid::Ulid::generate().to_string()));
    let cache = scope.desktop_usage_cache();
    let result =
        skill_studio_host::agent_reads::usage_compare_answer(&rt, &ctx, request, cache.as_deref());
    let envelope = ResultEnvelope::from_result(Operation::SkillUsage, &rt.scope, &ctx, result);
    finish_view(&envelope, view, request, json, time, |envelope| {
        output::print_data(envelope, view.limit, |data, view| {
            lists_text::compare_text(data, request.skill.is_some(), view)
        });
    })
}

/// Reports per-skill currency, via `ops::outdated`. Resolves `gh` off
/// `rt.ports.tools` the same way other CLI surfaces resolve external
/// binaries; a machine with no `gh` still returns a result, with every
/// skills.sh/dotagents skill's currency `Unknown` rather than an error.
fn run_outdated(
    scope: &ScopeArgs,
    skills: Vec<String>,
    answer: AnswerArgs,
    time: bool,
) -> ExitCode {
    let skills: Vec<_> = skills.into_iter().map(SkillName).collect();
    if answer.format.is_compact() {
        // One verdict per named skill, or per skill when `--fields` asks for
        // it. Otherwise only the skills and packs that need something.
        let fields = &answer.view.fields;
        let each = !skills.is_empty() || fields.iter().any(|field| field == "currency");
        let by_currency = answer.view.count_by.as_deref() == Some("currency");
        let request = CheckUpdatesRequest {
            skills: each.then_some(skills),
            count_by: by_currency.then_some(SkillCount::Currency),
            detail: answer.format.detail.unwrap_or_default(),
            ..Default::default()
        };
        return CompactCall {
            history: true,
            remote: true,
            ..CompactCall::local(scope, Operation::Outdated, answer, time)
        }
        .check_updates(&request);
    }
    let (view, json) = answer.envelope(None);
    let rt = match build_runtime_write::<ops::OutdatedReport>(scope, Operation::Outdated, json) {
        Ok(rt) => rt,
        Err(code) => return code,
    };
    let ctx = OpContext::with_cancel(
        CorrelationId(ulid::Ulid::generate().to_string()),
        interrupt_flag(),
    );
    let req = ScanRequest {
        skills,
        timings: false,
        ..Default::default()
    };
    let result = skill_studio_host::check_for_updates(&rt, &ctx, &req);
    let envelope = ResultEnvelope::from_result(Operation::Outdated, &rt.scope, &ctx, result);
    finish_view(&envelope, &view, &req, json, time, |envelope| {
        output::print_data(envelope, view.limit, |report, view| {
            let known = |name: &SkillName| report.records.contains_key(&name.0);
            let missing = not_installed(&rt, &ctx, &req.skills, known, view);
            if report.records.is_empty() && !missing.is_empty() {
                return missing;
            }
            with_missing(findings_text::outdated_text(report, view), &missing)
        });
    })
}

/// Prunes the global quarantine cap, via `ops::sweep_quarantine`. Global
/// scope only, matching the desktop's own startup sweep
/// (`skill_refresh.rs::run_startup_quarantine_sweep`) - a project's
/// `.agents/skills` quarantine directory is swept the next time that
/// project's own `remove` runs.
fn run_sweep_quarantine(scope: &ScopeArgs, json: bool, time: bool) -> ExitCode {
    let rt = match build_runtime_write::<ops::QuarantineSwept>(
        scope,
        Operation::SweepQuarantine,
        json,
    ) {
        Ok(rt) => rt,
        Err(code) => return code,
    };
    let ctx = OpContext::uncancellable(CorrelationId(ulid::Ulid::generate().to_string()));
    let result = ops::sweep_quarantine(&rt, &ctx, &RootScope::Global);
    let envelope = ResultEnvelope::from_result(Operation::SweepQuarantine, &rt.scope, &ctx, result);
    finish(&envelope, json, time, |envelope| {
        if envelope.data.is_some() {
            println!("Cleaned up the recovery folder. This cannot be undone.");
        }
    })
}

/// One `timing.jsonl` line, as written by the desktop's `timing_log`
/// (`apps/desktop/src-tauri/src/timing_log.rs`). Deserialized field-by-field
/// rather than sharing that struct: the desktop crate isn't a CLI
/// dependency, and the CLI only ever needs these five fields.
#[derive(serde::Deserialize)]
struct TimingLine {
    ts: String,
    command: String,
    elapsed_ms: u64,
    #[serde(default)]
    outcome: String,
    #[serde(default)]
    error: Option<String>,
}

/// Parses `path` into [`TimingRow`]s for `health::health_rollup`. A missing
/// file (no command has run yet) or an unparsable line is skipped, not a
/// hard error - `skill-studio health` on a fresh install just prints an
/// empty rollup.
fn read_timing_rows(path: &std::path::Path) -> Vec<TimingRow> {
    let Ok(text) = std::fs::read_to_string(path) else {
        return Vec::new();
    };
    text.lines()
        .filter_map(|line| serde_json::from_str::<TimingLine>(line).ok())
        .filter_map(|line| {
            let ts = chrono::DateTime::parse_from_rfc3339(&line.ts)
                .ok()?
                .with_timezone(&chrono::Utc);
            let outcome = if line.outcome == "error" {
                Outcome::Error
            } else {
                Outcome::Ok
            };
            Some(TimingRow {
                ts,
                command: line.command,
                elapsed_ms: line.elapsed_ms,
                outcome,
                error: line.error,
            })
        })
        .collect()
}

fn run_telemetry(action: &TelemetryCommand) -> ExitCode {
    let home = dirs::home_dir().unwrap_or_else(|| PathBuf::from("/"));
    let leases = scope::machine_lease_root();
    let env = skill_studio_host::telemetry::TelemetryProcessEnv::from_process();
    let saved = match action {
        TelemetryCommand::Status => Ok(()),
        TelemetryCommand::On => {
            skill_studio_host::telemetry::save_telemetry_enabled(&home, &leases, true)
        }
        TelemetryCommand::Off => {
            skill_studio_host::telemetry::save_telemetry_enabled(&home, &leases, false)
        }
        TelemetryCommand::Internal => {
            skill_studio_host::telemetry::mark_internal(&scope::data_root())
                .map_err(|error| error.to_string())
        }
    };
    if let Err(error) = saved {
        eprintln!("Could not save the telemetry setting: {error}");
        return ExitCode::FAILURE;
    }
    // Fixture panic for the CLI crash-report path. Only the integration
    // receiver test sets this; the payload quotes a path and skill name that
    // must never reach the receiver.
    if std::env::var_os("SKILL_STUDIO_TELEMETRY_SELF_TEST_PANIC").as_deref()
        == Some(std::ffi::OsStr::new("1"))
    {
        #[allow(clippy::panic)]
        {
            panic!("secret /Users/someone/.claude/skills/my-skill");
        }
    }
    println!(
        "{}",
        skill_studio_host::telemetry::telemetry_status_line(&home, &env)
    );
    ExitCode::SUCCESS
}

fn run_health(timing_log: Option<PathBuf>, json: bool) -> ExitCode {
    let path = timing_log.unwrap_or_else(scope::default_timing_log_path);
    let rows = read_timing_rows(&path);
    let now = chrono::Utc::now();
    let report = health::health_rollup(&rows, now, HEALTH_WINDOW);
    if json {
        // `HealthReport` borrows only our own DTOs; nothing in it can produce
        // a non-string map key or a non-finite float, the only ways this errs.
        let text = serde_json::to_string(&report)
            .unwrap_or_else(|e| format!(r#"{{"error":"failed to serialize the report: {e}"}}"#));
        println!("{text}");
    } else {
        let home = dirs::home_dir().unwrap_or_default();
        let view = text::View {
            limit: None,
            home: &home,
            style: text::Style::stdout(),
            partial: false,
        };
        print!("{}", machine_text::health_text(&report, &view));
    }
    ExitCode::SUCCESS
}

/// Polling interval for `watch`: a fixed-interval re-scan of the scope
/// roots, comparing the resulting `Inventory` (which carries the core's own
/// tag-and-length-framed content fingerprints, never a raw byte hash of our
/// own) against the last published snapshot. No `notify`/`fsevents`
/// dependency; this interval is short enough for the acceptance tests and
/// long enough not to hammer the disk.
const WATCH_POLL_INTERVAL: std::time::Duration = std::time::Duration::from_millis(200);

/// One line of `watch --json` output: a revision and the inventory it names.
///
/// The watcher already holds the inventory it compared against, so it sends
/// it rather than making the reader run its own `scan`. A revision-only line
/// would force that second scan to race the watcher: the reader would read a
/// newer state from disk and label it with the older revision it was handed.
#[derive(serde::Serialize)]
struct WatchLine<'a> {
    revision: u64,
    inventory: &'a Inventory,
}

fn interrupt_flag() -> Arc<std::sync::atomic::AtomicBool> {
    let interrupted = Arc::new(std::sync::atomic::AtomicBool::new(false));
    {
        let interrupted = interrupted.clone();
        // Best-effort: if the handler cannot be installed, the process still
        // exits (non-130) on the next unhandled SIGINT rather than hanging.
        let _ = ctrlc::set_handler(move || {
            interrupted.store(true, std::sync::atomic::Ordering::SeqCst);
        });
    }

    interrupted
}

fn run_watch(
    scope: &ScopeArgs,
    since: Option<u64>,
    max_seconds: Option<u64>,
    json: bool,
    time: bool,
) -> ExitCode {
    let deadline = max_seconds.and_then(|secs| {
        std::time::Instant::now().checked_add(std::time::Duration::from_secs(secs))
    });
    let interrupted = interrupt_flag();
    let snapshots: SnapshotCell<Inventory> = SnapshotCell::new();
    loop {
        if interrupted.load(std::sync::atomic::Ordering::SeqCst) {
            return ExitCode::from(130);
        }

        let rt = match build_runtime::<Inventory>(scope, Operation::Scan, json) {
            Ok(rt) => rt,
            Err(code) => return code,
        };
        let ctx = OpContext::uncancellable(CorrelationId(ulid::Ulid::generate().to_string()));
        let req = ScanRequest::default();
        let scan_result = ops::scan(&rt, &ctx, &req);
        print_timing(time, ctx.take_timing().as_ref());
        match scan_result {
            Ok(inventory) => {
                let previous = snapshots.current();
                let changed = previous.as_ref().is_none_or(|prev| prev.value != inventory);
                if changed {
                    let is_initial = previous.is_none();
                    let revision = snapshots.publish(inventory);
                    let suppress_initial = is_initial && since.is_some_and(|s| s == revision.0);
                    if !suppress_initial {
                        // `publish` just set this snapshot; `None` here
                        // would mean another thread cleared it between the
                        // two calls, which never happens in this
                        // single-threaded loop - skip the line rather than
                        // panic if that invariant is ever wrong.
                        let Some(published) = snapshots.current() else {
                            continue;
                        };
                        let line = WatchLine {
                            revision: revision.0,
                            inventory: &published.value,
                        };
                        print_watch_line(&line, json);
                    }
                }
            }
            Err(err) => {
                eprintln!("{}: {}", err.code.as_str(), err.message);
            }
        }

        if interrupted.load(std::sync::atomic::Ordering::SeqCst) {
            return ExitCode::from(130);
        }
        let pause = match deadline {
            Some(deadline) => {
                let left = deadline.saturating_duration_since(std::time::Instant::now());
                if left.is_zero() {
                    return ExitCode::SUCCESS;
                }
                left.min(WATCH_POLL_INTERVAL)
            }
            None => WATCH_POLL_INTERVAL,
        };
        std::thread::sleep(pause);
        if deadline.is_some_and(|deadline| std::time::Instant::now() >= deadline) {
            return ExitCode::SUCCESS;
        }
    }
}

/// Prints one `watch` line. Stdout flushes at each newline, so a piped
/// reader sees the line at once, and a closed pipe ends the watch.
fn print_watch_line(line: &WatchLine, json: bool) {
    if json {
        // `WatchLine` borrows only our own DTOs; nothing in it can produce a
        // non-string map key or a non-finite float, the only ways this errs.
        let text = serde_json::to_string(line).unwrap_or_else(|e| {
            format!(r#"{{"error":"failed to serialize the watch line: {e}"}}"#)
        });
        println!("{text}");
    } else {
        println!(
            "revision {}: {} skill(s)",
            line.revision,
            line.inventory.skills.len()
        );
    }
}

fn run_feedback(
    task: Option<String>,
    kind: Option<String>,
    impact: Option<String>,
    description: Option<String>,
    tool: Option<&str>,
    json: bool,
) -> ExitCode {
    if let Some(error) = skill_studio_host::telemetry::feedback_refusal() {
        eprintln!("{}", error.message());
        return ExitCode::FAILURE;
    }
    let Some(task) = field_or_prompt(task, "What were you doing?", json) else {
        return missing_feedback_flags();
    };
    let Some(kind) = field_or_prompt(kind, "Kind (missing, broken, confusing, idea)", json) else {
        return missing_feedback_flags();
    };
    let Some(impact) = field_or_prompt(impact, "Impact (blocked, worked_around, friction)", json)
    else {
        return missing_feedback_flags();
    };
    let Some(description) = field_or_prompt(description, "What happened?", json) else {
        return missing_feedback_flags();
    };
    let feedback = match skill_studio_host::telemetry::Feedback::try_new(
        &task,
        &kind,
        &impact,
        &description,
        tool,
        skill_studio_host::telemetry::FeedbackSource::Cli,
    ) {
        Ok(feedback) => feedback,
        Err(error) => {
            eprintln!("{}", error.message());
            return ExitCode::FAILURE;
        }
    };
    match skill_studio_host::telemetry::send_feedback(&feedback) {
        Ok(id) if json => {
            println!("{}", serde_json::json!({ "feedback_id": id }));
            ExitCode::SUCCESS
        }
        Ok(id) => {
            println!("Sent feedback {id}");
            ExitCode::SUCCESS
        }
        Err(error) => {
            eprintln!("{}", error.message());
            ExitCode::FAILURE
        }
    }
}

fn field_or_prompt(value: Option<String>, label: &str, json: bool) -> Option<String> {
    use std::io::{IsTerminal, Write};
    if value.as_ref().is_some_and(|text| !text.trim().is_empty()) {
        return value;
    }
    if json {
        return None;
    }
    if !std::io::stdin().is_terminal() || !std::io::stderr().is_terminal() {
        return None;
    }
    let mut stderr = std::io::stderr();
    let _ = write!(stderr, "{label}: ");
    let _ = stderr.flush();
    let mut line = String::new();
    if std::io::stdin().read_line(&mut line).is_err() {
        return None;
    }
    let trimmed = line.trim();
    if trimmed.is_empty() {
        None
    } else {
        Some(trimmed.to_owned())
    }
}

fn missing_feedback_flags() -> ExitCode {
    eprintln!("Pass --task, --kind, --impact and --description.");
    ExitCode::FAILURE
}

/// Shared tail for every `run_*`: prints JSON or the human table, then
/// returns the envelope's exit code.
fn finish<T: serde::Serialize + ops::Outcome>(
    envelope: &ResultEnvelope<T>,
    json: bool,
    time: bool,
    print_table: impl FnOnce(&ResultEnvelope<T>),
) -> ExitCode {
    const {
        assert!(
            T::LISTS.is_empty(),
            "a result with lists to page needs ViewArgs and finish_view, or its cursor cannot be sent back"
        );
    }
    finish_view(
        envelope,
        &ViewRequest::default(),
        &(),
        json,
        time,
        print_table,
    )
}

fn finish_view<T: serde::Serialize + ops::Outcome>(
    envelope: &ResultEnvelope<T>,
    view: &ViewRequest,
    request: &impl serde::Serialize,
    json: bool,
    time: bool,
    print_table: impl FnOnce(&ResultEnvelope<T>),
) -> ExitCode {
    skill_studio_host::telemetry::record_unstarted_error(
        skill_studio_host::telemetry::Surface::Cli,
        envelope,
    );
    let status = if json {
        output::print_json(envelope, view, request, time)
    } else {
        output::print_errors(envelope);
        print_table(envelope);
        envelope.exit_status()
    };
    print_timing(time, envelope.timings.as_ref());
    exit_code(status)
}

/// [`finish`] for a command that changes something: prints its receipt, and
/// the undo command of each change that history can undo.
fn finish_change<T: serde::Serialize + ops::Outcome>(
    rt: &Runtime,
    ctx: &OpContext,
    envelope: &ResultEnvelope<T>,
    json: bool,
    time: bool,
    receipt: impl FnOnce(&T, &text::View<'_>) -> receipts_text::Receipt,
) -> ExitCode {
    finish(envelope, json, time, |envelope| {
        print_receipt(rt, ctx, envelope, receipt);
    })
}

/// [`finish_change`] for an undo. Its answer names the skill of the change;
/// history also names the others that a `dotagents install` wrote.
fn finish_restore(
    rt: &Runtime,
    ctx: &OpContext,
    envelope: &ResultEnvelope<skill_studio_core::dto::RestoreOutcome>,
    json: bool,
    time: bool,
) -> ExitCode {
    finish_change(rt, ctx, envelope, json, time, |outcome, view| {
        let undone = &outcome.reverted_event_id;
        let effect = ops::undo_effects(rt, [undone]).unwrap_or_default();
        let also = effect
            .get(undone)
            .map_or(&[][..], |effect| &effect.rewritten);
        receipts_text::restored(outcome, also, view)
    })
}

/// The receipt of a finished change. After an error that stopped a change
/// part way there is no data, only the events of what was written.
fn print_receipt<T: serde::Serialize>(
    rt: &Runtime,
    ctx: &OpContext,
    envelope: &ResultEnvelope<T>,
    receipt: impl FnOnce(&T, &text::View<'_>) -> receipts_text::Receipt,
) {
    if envelope.data.is_none() && !envelope.event_ids.is_empty() {
        let receipt = receipts_text::stopped(&envelope.event_ids);
        print!("{}", receipt_with_undo(rt, ctx, &receipt));
    }
    output::print_data(envelope, None, |data, view| {
        receipt_with_undo(rt, ctx, &receipt(data, view))
    });
}

/// A receipt, and the one undo command for all the command changed, when
/// history can undo it.
fn receipt_with_undo(rt: &Runtime, ctx: &OpContext, receipt: &receipts_text::Receipt) -> String {
    // The changes are the newest rows, except for a cleanup row or another
    // program's change after them.
    let changed = |id: &EventId| receipt.changes.iter().any(|(_, other)| other == id);
    let unchanged = receipt.unchanged.iter().filter(|(_, id)| !changed(id));
    let changes: Vec<_> = receipt.changes.iter().chain(unchanged).collect();
    let recent = if changes.is_empty() {
        Vec::new()
    } else {
        let request = ListEventsRequest {
            limit: changes.len() as u32 + ops::DEFAULT_EVENT_LIMIT,
            ..Default::default()
        };
        ops::list_events(rt, ctx, &request).unwrap_or_default()
    };
    let ids = changes.iter().map(|(_, id)| id);
    let effects = ops::undo_effects(rt, ids).unwrap_or_default();
    let named: Vec<&String> = receipt
        .changes
        .iter()
        .flat_map(|(names, _)| names)
        .collect();
    let mut also = std::collections::BTreeSet::new();
    let mut listed = Vec::new();
    let mut installed = String::new();
    let mut undoable = None;
    for (index, (names, id)) in changes.iter().enumerate() {
        let Some(event) = recent.iter().find(|event| {
            event.id == *id && event.restore == skill_studio_core::dto::RestoreCapability::Yes
        }) else {
            continue;
        };
        let effect = effects.get(id);
        let others = effect.into_iter().flat_map(|effect| &effect.also);
        let others: Vec<String> = others
            .map(|skill| skill.0.clone())
            .filter(|skill| !names.contains(skill))
            .collect();
        if index >= receipt.changes.len() {
            if others.is_empty() {
                continue;
            }
            let what = text::joined(&others);
            installed = format!("{installed}The same install changed {what}.\n");
        } else {
            also.extend(others);
            if names.is_empty() && effect.is_none_or(|effect| effect.copy.is_none()) {
                listed.push(event.skill.0.clone());
            }
        }
        undoable = Some(id);
    }
    // One undo takes back all of the command, so the receipt offers that one.
    let undo = undoable.map(|id| {
        let whole = ops::undo_whole(rt, id).unwrap_or_else(|_| ops::UndoWhole::one(id));
        let effects = ops::undo_effects(rt, &whole.changes).unwrap_or_default();
        also.extend(
            recent
                .iter()
                .filter(|event| whole.changes.contains(&event.id))
                .filter(|event| !changes.iter().any(|(_, id)| *id == event.id))
                .map(|event| event.skill.0.clone()),
        );
        also.retain(|skill| !named.contains(&skill) && !listed.contains(skill));
        let projects = effects.values().flat_map(|effect| &effect.projects);
        receipts_text::Undo {
            command: text::undo_command(&whole.code.0, "", projects),
            also: also.into_iter().collect(),
            one_by_one: whole.changes.len() > 1
                && effects.values().all(|effect| effect.batch.is_none()),
        }
    });
    listed.dedup();
    if receipt.changes.len() > 1 && !listed.is_empty() {
        installed = format!("{installed}Changed: {}.\n", text::first_names(&listed));
    }
    format!(
        "{}{}{}",
        receipt.text,
        installed,
        receipts_text::undo_text(receipt, undo.as_ref())
    )
}

/// A `run_*` command's early exit for a client-side validation failure
/// (a bad flag combination, an unreadable `--source-dir`) caught before the
/// op itself ever runs: wraps `err` in the same `ResultEnvelope` shape a
/// failed op would produce, so a caller sees one consistent error report
/// either way.
fn early_error<T: serde::Serialize + ops::Outcome>(
    operation: Operation,
    scope: &skill_studio_core::NormalizedScope,
    ctx: &OpContext,
    err: skill_studio_core::CoreError,
    json: bool,
    time: bool,
) -> ExitCode {
    let envelope = ResultEnvelope::<T>::from_result(operation, scope, ctx, Err(err));
    finish(&envelope, json, time, |_| {})
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum TurnOffMode {
    Check,
    Apply,
    Unconfirmed,
}

/// The MCP `turn_off` or `turn_on` answer.
#[allow(clippy::too_many_arguments)]
fn run_agent_switch(
    scope: &ScopeArgs,
    operation: Operation,
    target: BatchTargets,
    project_path: Option<PathBuf>,
    agent: String,
    confirm: bool,
    write: WriteArgs,
    time: bool,
) -> ExitCode {
    let request = AgentWriteRequest {
        skills: target.skills(),
        agent,
        project_path,
        confirm_shared: confirm,
        detail: write.format.detail.unwrap_or_default(),
        dry_run: write.dry_run,
    };
    CompactCall {
        project: request.project_path.as_deref(),
        ..CompactCall::write(scope, operation, write, time)
    }
    .apply(
        &request,
        if operation == Operation::TurnOffForAgent {
            agent_writes::turn_off
        } else {
            agent_writes::turn_on
        },
    )
}

fn run_turn_off(
    scope: &ScopeArgs,
    target: &TargetArgs,
    project: Option<&std::path::Path>,
    agent: &str,
    mode: TurnOffMode,
    json: bool,
    time: bool,
) -> ExitCode {
    use skill_studio_core::dto::{AgentOffCheck, AgentOffOutcome, AgentOffRequest};
    use skill_studio_core::ops_agent_off;
    let operation = Operation::TurnOffForAgent;
    let in_project = project.is_none() && !scope.project_paths().is_empty();
    // A check writes nothing, so it also works on a fixture. Confirm needs
    // the write runtime.
    let rt = if mode == TurnOffMode::Check {
        build_runtime_with_project::<AgentOffCheck>(scope, operation, json, project)
    } else {
        build_runtime_write_with_project::<AgentOffOutcome>(scope, operation, json, project)
    };
    let mut rt = match rt {
        Ok(rt) => rt,
        Err(code) => return code,
    };
    if mode == TurnOffMode::Check {
        // Like a dry run: a check must not look like a skill turned off.
        rt.ports.telemetry = Arc::new(skill_studio_core::ports::NoopTelemetry);
    }
    let ctx = OpContext::uncancellable(CorrelationId(ulid::Ulid::generate().to_string()));
    let request = || -> Result<AgentOffRequest, skill_studio_core::CoreError> {
        let agent = AgentId::parse_harness(agent)?;
        Ok(AgentOffRequest {
            project_path: project.map(std::path::Path::to_path_buf),
            deployment_id: resolve_target(
                &rt,
                &ctx,
                target,
                project.map_or(TargetKind::TurnOff(&agent), |project| {
                    TargetKind::InProject(&agent, project)
                }),
            )?,
            agent,
        })
    };
    if mode == TurnOffMode::Check {
        let mut copy = String::new();
        let result = rt.run(operation, &ctx, || {
            let req = request()?;
            req.deployment_id.as_str().clone_into(&mut copy);
            ops_agent_off::turn_off_check(&rt, &ctx, &req)
        });
        let envelope = ResultEnvelope::from_result(operation, &rt.scope, &ctx, result);
        return finish(&envelope, json, time, |envelope| {
            output::print_data(envelope, None, |check, view| {
                let name = target.skill.as_deref().unwrap_or("this skill");
                let picked = match (&target.skill, &target.copy) {
                    (_, Some(copy)) => format!("--ref {}", text::shell_word(copy)),
                    (Some(skill), None) => text::shell_word(skill),
                    (None, None) => String::new(),
                };
                let mut run = format!("turn-off {picked} --agent {}", text::shell_word(agent));
                if let Some(path) = project {
                    run.push_str(" --project-path ");
                    run.push_str(&text::shell_word(&path.to_string_lossy()));
                }
                receipts_text::turn_off_check(check, name, &copy, agent, &run, in_project, view)
            });
        });
    }
    let result = ops_agent_off::turn_off_for_agent_with_request(&rt, &ctx, || {
        let req = request()?;
        if mode == TurnOffMode::Unconfirmed {
            ops_agent_off::require_confirmation(&rt, &ctx, &req, true)?;
        }
        Ok(req)
    });
    let envelope = ResultEnvelope::from_result(operation, &rt.scope, &ctx, result);
    finish_change(&rt, &ctx, &envelope, json, time, |outcome, view| {
        receipts_text::turned_off(outcome, in_project, project, view)
    })
}

fn run_turn_on(
    scope: &ScopeArgs,
    target: &TargetArgs,
    project: Option<&std::path::Path>,
    agent: &str,
    confirm: bool,
    json: bool,
    time: bool,
) -> ExitCode {
    use skill_studio_core::dto::{AgentOffRequest, AgentOnOutcome};
    let operation = Operation::TurnOnForAgent;
    let mut copy = String::new();
    let rt =
        match build_runtime_write_with_project::<AgentOnOutcome>(scope, operation, json, project) {
            Ok(rt) => rt,
            Err(code) => return code,
        };
    let ctx = OpContext::uncancellable(CorrelationId(ulid::Ulid::generate().to_string()));
    let result =
        skill_studio_core::ops_agent_off::turn_on_for_agent_with_request(&rt, &ctx, || {
            let agent = AgentId::parse_harness(agent)?;
            let id = resolve_target(
                &rt,
                &ctx,
                target,
                project.map_or(TargetKind::TurnOn(&agent), |project| {
                    TargetKind::InProject(&agent, project)
                }),
            )?;
            id.as_str().clone_into(&mut copy);
            let req = AgentOffRequest {
                project_path: project.map(std::path::Path::to_path_buf),
                deployment_id: id,
                agent,
            };
            if !confirm {
                skill_studio_core::ops_agent_off::require_confirmation(&rt, &ctx, &req, false)?;
            }
            Ok(req)
        });
    let envelope = ResultEnvelope::from_result(operation, &rt.scope, &ctx, result);
    finish_change(&rt, &ctx, &envelope, json, time, |outcome, view| {
        let in_project = project.is_none() && !scope.project_paths().is_empty();
        receipts_text::turned_on(outcome, &copy, in_project, project, view)
    })
}

/// CLI read adapter for the compact MCP answer. The tool name and the
/// request without paging must match MCP so either can continue a page.
struct CompactCall<'a> {
    scope: &'a ScopeArgs,
    project: Option<&'a std::path::Path>,
    operation: Operation,
    answer: AnswerArgs,
    /// Open the change history.
    history: bool,
    /// Asks sources, so Ctrl-C must stop the tools it runs.
    remote: bool,
    /// Changes skills, or previews it.
    write: Option<Write>,
    time: bool,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Write {
    Apply,
    Preview,
}

impl<'a> CompactCall<'a> {
    fn local(scope: &'a ScopeArgs, operation: Operation, answer: AnswerArgs, time: bool) -> Self {
        Self {
            scope,
            project: None,
            operation,
            answer,
            history: false,
            remote: false,
            write: None,
            time,
        }
    }

    fn write(scope: &'a ScopeArgs, operation: Operation, args: WriteArgs, time: bool) -> Self {
        let answer = AnswerArgs {
            view: ViewArgs::default(),
            format: args.format,
        };
        Self {
            write: Some(if args.dry_run {
                Write::Preview
            } else {
                Write::Apply
            }),
            ..Self::local(scope, operation, answer, time)
        }
    }

    /// Runs an MCP write, or its dry run when the request asks for one, as
    /// one operation: `undo` of a park must not also count as an unpark.
    fn apply<R: WriteOptions>(
        self,
        request: &R,
        write: impl FnOnce(&Runtime, &OpContext, &R) -> Result<WriteAnswer, CoreError>,
    ) -> ExitCode {
        let operation = self.operation;
        let (_, lease_root) = self.scope.resolve_with_extra_project(self.project);
        self.run(&("write", ()), |rt, ctx| {
            // A failed probe must not block a real write.
            let umask = if request.dry_run() {
                skill_studio_host::process_umask()
                    .map_err(|error| CoreError::io(std::env::temp_dir(), error))?
            } else {
                0
            };
            run_write(
                rt,
                ctx,
                request,
                umask,
                || Arc::new(DryRunLeases::new(lease_root)),
                |rt, ctx, request| rt.run(operation, ctx, || write(rt, ctx, request)),
            )
        })
    }

    /// Runs an MCP write that plans its own dry run. The plan asks sources on
    /// the real disk, so its leases create no lock file there.
    fn apply_planned<T: AnswerPayload + ops::Outcome>(
        self,
        write: impl FnOnce(&Runtime, &OpContext) -> Result<T, CoreError>,
    ) -> ExitCode {
        let operation = self.operation;
        let preview = self.write == Some(Write::Preview);
        let (_, lease_root) = self.scope.resolve_with_extra_project(self.project);
        self.run(&("write", ()), |rt, ctx| {
            let mut rt = rt.clone();
            if preview {
                rt.ports.leases = Arc::new(DryRunLeases::new(lease_root));
            }
            rt.run(operation, ctx, || write(&rt, ctx))
        })
    }

    /// The MCP `install` answer, for `add` and `pack add`.
    fn install(self, request: Result<InstallSkillsRequest, CoreError>) -> ExitCode {
        self.apply_planned(|rt, ctx| {
            let request = request?;
            let git = rt.ports.spawner.clone();
            let git = git
                .filter(|_| request.pack.is_some() && request.skills.is_empty())
                .map(skill_studio_host::GitPackRemote::new);
            let mut rt = rt.clone();
            // The pack plan only reads; the plan of one skill writes to memory.
            if request.dry_run && request.pack.is_none() {
                let umask = skill_studio_host::process_umask()
                    .map_err(|error| CoreError::io(std::env::temp_dir(), error))?;
                let leases = rt.ports.leases.clone();
                rt = skill_studio_core::dry_run::DryRun::runtime(&rt, leases, umask).0;
            }
            install_skills::install(&rt, ctx, &request, git.as_ref().map(|git| git as _))
        })
    }

    /// The MCP `check_updates` answer, for `outdated` and `pack --remote`.
    fn check_updates(self, request: &CheckUpdatesRequest) -> ExitCode {
        self.run(&("check_updates", request), |rt, ctx| {
            let git = rt.ports.spawner.clone();
            let git = git.map(skill_studio_host::GitPackRemote::new);
            skill_studio_host::agent_report_reads::check_updates_answer(
                rt,
                ctx,
                request,
                git.as_ref().map(|git| git as _),
            )
        })
    }

    fn run<T: AnswerPayload>(
        self,
        query: &(&str, impl serde::Serialize),
        call: impl FnOnce(&Runtime, &OpContext) -> Result<T, CoreError>,
    ) -> ExitCode {
        use skill_studio_core::ErrorCode;

        let (raw, lease_root) = self.scope.resolve_with_extra_project(self.project);
        let correlation = CorrelationId(ulid::Ulid::generate().to_string());
        let ctx = if self.remote {
            OpContext::with_cancel(correlation, interrupt_flag())
        } else {
            OpContext::uncancellable(correlation)
        };
        let runtime = match self.write {
            None => read_runtime(
                self.scope,
                &raw,
                lease_root.clone(),
                self.operation,
                self.history,
            ),
            Some(write) => {
                let preview = write == Write::Preview;
                write_runtime(
                    self.scope,
                    &raw,
                    lease_root.clone(),
                    self.operation,
                    preview,
                )
            }
        };
        let (scope, result) = match runtime {
            Ok(mut rt) => {
                // As in MCP, only open existing locks and flag a read through a busy writer.
                let leases = Arc::new(ReadThroughLeases::new(rt.ports.leases.clone(), lease_root));
                if self.write.is_none() {
                    rt.ports.leases = leases.clone();
                }
                let result = call(&rt, &ctx)
                    .map(|mut answer| {
                        if leases.met_busy() {
                            answer.mark_partial(BUSY_READ_NOTE.to_owned());
                        }
                        answer
                    })
                    .map_err(|mut error| {
                        // A write that is refused can still have folder warnings.
                        let mut detail = ctx.take_warnings();
                        if !detail.is_empty() {
                            detail.extend(error.detail.take().filter(|text| !text.is_empty()));
                            error.detail = Some(detail.join("\n"));
                        }
                        fold_error_path(error, &rt.scope)
                    });
                (AnswerScope::of(&rt.scope.effective()), result)
            }
            Err(error) => {
                let error = fold_error_path(error, &raw);
                (
                    AnswerScope {
                        id: skill_studio_core::ScopeId::for_canonical_home(&raw.home_root),
                        kind: raw.kind,
                        home: raw.home_root,
                    },
                    Err(error),
                )
            }
        };
        let timing = ctx.take_timing();
        if let Err(error) = &result {
            if timing.is_none() {
                skill_studio_host::telemetry::record_early_refusal(
                    skill_studio_host::telemetry::Surface::Cli,
                    self.operation,
                    &ctx.correlation_id,
                    error.code,
                );
            }
        }
        let read_error = result.as_ref().err().map(|error| error.code);
        let done_status = result.as_ref().map_or(0, AnswerPayload::exit_status);
        let meta = AnswerMeta {
            correlation_id: ctx.correlation_id.0.clone(),
            scope,
        };
        let mut answer = agent_answer(
            result,
            &self.answer.view.into(),
            self.answer.format.detail.unwrap_or_default(),
            query,
            &meta,
        );
        // `pack --remote` that could not check a pack is incomplete.
        let unchecked_pack = matches!(self.operation, Operation::PackList | Operation::PackShow)
            && answer.structured["packs_unknown"].is_u64();
        // A bad view (e.g. a stale cursor) overrides even a partial read.
        let status = if answer.is_error {
            read_error
                .unwrap_or(ErrorCode::InvalidRequest)
                .exit_status()
        } else if unchecked_pack || answer.structured["partial"] == true {
            ErrorCode::Incomplete.exit_status()
        } else {
            done_status
        };
        answer.structured["meta"] = answer.meta;
        output::write_json(&answer.structured);
        print_timing(self.time, timing.as_ref());
        exit_code(status)
    }
}

fn run_extras(scope: &ScopeArgs, view: &ViewRequest, json: bool, time: bool) -> ExitCode {
    let rt = match build_runtime::<skill_studio_core::extras::ExtrasReport>(
        scope,
        Operation::Extras,
        json,
    ) {
        Ok(rt) => rt,
        Err(code) => return code,
    };
    let ctx = OpContext::uncancellable(CorrelationId(ulid::Ulid::generate().to_string()));
    let result = ops::extras(
        &rt,
        &ctx,
        &skill_studio_core::extras::ExtrasRequest::default(),
    );
    let envelope = ResultEnvelope::from_result(Operation::Extras, &rt.scope, &ctx, result);
    finish_view(&envelope, view, &(), json, time, |envelope| {
        output::print_data(envelope, view.limit, lists_text::extras_text);
    })
}

fn run_links(
    scope: &ScopeArgs,
    mut request: skill_studio_core::ops_skill_links::SkillLinksRequest,
    agent: Option<&str>,
    view: &ViewRequest,
    json: bool,
    time: bool,
) -> ExitCode {
    let rt = match build_runtime::<skill_studio_core::ops_skill_links::SkillLinksReport>(
        scope,
        Operation::SkillLinks,
        json,
    ) {
        Ok(rt) => rt,
        Err(code) => return code,
    };
    let ctx = OpContext::uncancellable(CorrelationId(ulid::Ulid::generate().to_string()));
    let result = agent
        .map(AgentId::parse_harness)
        .transpose()
        .and_then(|agent| {
            request.agent = agent;
            skill_studio_core::ops_skill_links::skill_links(&rt, &ctx, &request)
        });
    let envelope = ResultEnvelope::from_result(Operation::SkillLinks, &rt.scope, &ctx, result);
    finish_view(&envelope, view, &request, json, time, |envelope| {
        output::print_data(envelope, view.limit, |report, view| {
            findings_text::links_text(report, &request, view)
        });
    })
}

fn run_skill_sessions(
    scope: &ScopeArgs,
    request: &skill_studio_core::skill_sessions::SkillSessionsRequest,
    view: &ViewRequest,
    actions: bool,
    days: Option<u32>,
    json: bool,
    time: bool,
) -> ExitCode {
    let rt = match build_runtime::<skill_studio_core::skill_sessions::SkillSessionsReport>(
        scope,
        Operation::SkillSessions,
        json,
    ) {
        Ok(rt) => rt,
        Err(code) => return code,
    };
    let ctx = OpContext::uncancellable(CorrelationId(ulid::Ulid::generate().to_string()));
    if actions {
        let result = skill_studio_core::skill_sessions::actions::report(&rt, &ctx, request, days);
        let envelope =
            ResultEnvelope::from_result(Operation::SkillSessions, &rt.scope, &ctx, result);
        return finish_view(
            &envelope,
            view,
            &(request, "actions", days),
            json,
            time,
            |envelope| {
                output::print_data(envelope, view.limit, lists_text::actions_text);
            },
        );
    }
    let result = skill_studio_core::skill_sessions::skill_sessions(&rt, &ctx, request);
    let envelope = ResultEnvelope::from_result(Operation::SkillSessions, &rt.scope, &ctx, result);
    finish_view(&envelope, view, request, json, time, |envelope| {
        output::print_data(envelope, view.limit, lists_text::sessions_text);
    })
}

fn run_listing(
    scope: &ScopeArgs,
    agent: Option<AgentId>,
    forecast: ForecastArgs,
    answer: AnswerArgs,
    time: bool,
) -> ExitCode {
    if answer.format.is_compact() {
        if let Some(flag) = forecast.given() {
            refuse_arguments(format!("{flag} requires --json=full"));
        }
        let request = SkillListsRequest {
            agent,
            detail: answer.format.detail.unwrap_or_default(),
            ..SkillListsRequest::default()
        };
        return CompactCall::local(scope, Operation::Listing, answer, time)
            .run(&("skill_lists", &request), |rt, ctx| {
                skill_studio_host::agent_report_reads::skill_lists_answer(rt, ctx, &request)
            });
    }
    let (view, json) = answer.envelope(agent.map(|_| "--agent"));
    let request = forecast.request();
    let rt = match build_runtime::<skill_studio_core::listing_visibility::ListingReport>(
        scope,
        Operation::Listing,
        json,
    ) {
        Ok(rt) => rt,
        Err(code) => return code,
    };
    let ctx = OpContext::uncancellable(CorrelationId(ulid::Ulid::generate().to_string()));
    let result = skill_studio_core::listing_visibility::listing(&rt, &ctx, &request);
    let envelope = ResultEnvelope::from_result(Operation::Listing, &rt.scope, &ctx, result);
    finish_view(&envelope, &view, &request, json, time, |envelope| {
        output::print_data(envelope, view.limit, lists_text::listing_text);
    })
}

fn run_invocation(
    scope: &ScopeArgs,
    skills: Vec<String>,
    policy: Option<InvocationPolicy>,
    view: &ViewRequest,
    write: WriteArgs,
    time: bool,
) -> ExitCode {
    use skill_studio_core::ops_invocation::{invocation, InvocationReport, InvocationRequest};
    if policy.is_some() && *view != ViewRequest::default() {
        <Cli as clap::CommandFactory>::command()
            .error(
                clap::error::ErrorKind::ArgumentConflict,
                "--limit, --cursor, --fields and --count-by do not apply to --manual or --auto",
            )
            .exit();
    }
    // A list has no compact answer yet: it keeps the envelope.
    if let (Some(policy), true) = (policy, write.format.is_compact()) {
        let request = SetModeRequest {
            skills,
            mode: if policy == InvocationPolicy::UserOnly {
                SkillMode::Manual
            } else {
                SkillMode::Auto
            },
            agent: None,
            detail: write.format.detail.unwrap_or_default(),
            dry_run: write.dry_run,
        };
        return CompactCall::write(scope, Operation::Invocation, write, time)
            .apply(&request, agent_writes::set_mode);
    }
    let json = write.envelope(None);
    let skill = only_skill(skills);
    let rt = match if policy.is_some() {
        build_runtime_write::<InvocationReport>(scope, Operation::Invocation, json)
    } else {
        build_runtime::<InvocationReport>(scope, Operation::Invocation, json)
    } {
        Ok(rt) => rt,
        Err(code) => return code,
    };
    let ctx = OpContext::uncancellable(CorrelationId(ulid::Ulid::generate().to_string()));
    let req = InvocationRequest {
        skill: skill.map(SkillName),
        policy,
        deployment_id: None,
    };
    let result = invocation(&rt, &ctx, &req);
    let envelope = ResultEnvelope::from_result(Operation::Invocation, &rt.scope, &ctx, result);
    finish_view(&envelope, view, &req, json, time, |envelope| {
        if let Some(policy) = policy {
            return print_receipt(&rt, &ctx, envelope, |data, view| {
                receipts_text::invocation_set(data, policy, view)
            });
        }
        output::print_data(envelope, view.limit, |data, view| {
            lists_text::invocation_text(data, req.skill.is_some(), view)
        });
    })
}

fn run_invocation_mismatches(
    scope: &ScopeArgs,
    view: &ViewRequest,
    json: bool,
    time: bool,
) -> ExitCode {
    use skill_studio_core::ops_invocation::{invocation, InvocationRequest};
    let rt =
        match build_runtime::<answers::InvocationMismatches>(scope, Operation::Invocation, json) {
            Ok(rt) => rt,
            Err(code) => return code,
        };
    let ctx = OpContext::uncancellable(CorrelationId(ulid::Ulid::generate().to_string()));
    let result = invocation(&rt, &ctx, &InvocationRequest::default());
    if !json {
        let envelope = ResultEnvelope::from_result(Operation::Invocation, &rt.scope, &ctx, result);
        return finish_view(&envelope, view, &(), json, time, |envelope| {
            output::print_data(envelope, view.limit, lists_text::mismatches_text);
        });
    }
    let answer = result.map(|report| answers::invocation_mismatches(&report));
    let envelope = ResultEnvelope::from_result(Operation::Invocation, &rt.scope, &ctx, answer);
    finish_view(&envelope, view, &(), json, time, |_| {})
}

fn run_fork_job<T: ops::Outcome + serde::Serialize>(
    skill: String,
    scope: &ScopeArgs,
    json: bool,
    time: bool,
    operation: Operation,
    run: impl FnOnce(
        &Runtime,
        &OpContext,
        &skill_studio_core::ops_fork::ForkRequest,
    ) -> Result<T, skill_studio_core::error::CoreError>,
    receipt: impl FnOnce(&T, &text::View<'_>) -> receipts_text::Receipt,
) -> ExitCode {
    let rt = match build_runtime_write::<T>(scope, operation, json) {
        Ok(rt) => rt,
        Err(code) => return code,
    };
    let ctx = OpContext::uncancellable(CorrelationId(ulid::Ulid::generate().to_string()));
    let request = skill_studio_core::ops_fork::ForkRequest {
        skill: SkillName(skill),
        deployment_id: None,
    };
    let result = run(&rt, &ctx, &request);
    let envelope = ResultEnvelope::from_result(operation, &rt.scope, &ctx, result);
    finish_change(&rt, &ctx, &envelope, json, time, receipt)
}

fn run_pack(action: PackCommand, time: bool) -> ExitCode {
    use skill_studio_core::pack::{PackListRequest, PackReport, PackShowRequest};
    let (source, args) = match action {
        PackCommand::List { args } => (None, args),
        PackCommand::Show { source, args } => (Some(source), args),
        PackCommand::Export {
            dir,
            skills,
            source,
            args,
        } => return run_pack_export(dir, skills, source, &args, time),
        write => return run_pack_action(write, Vec::new(), time),
    };
    let operation = if source.is_some() {
        Operation::PackShow
    } else {
        Operation::PackList
    };
    if args.answer.format.is_compact() {
        return run_packs_json(source, args, operation, time);
    }
    let (view, json) = args.answer.envelope(None);
    let rt = match build_runtime_with_project::<PackReport>(
        &args.scope,
        operation,
        json,
        args.project_path.as_deref(),
    ) {
        Ok(rt) => rt,
        Err(code) => return code,
    };
    let remote = rt
        .ports
        .spawner
        .clone()
        .filter(|_| args.remote)
        .map(skill_studio_host::GitPackRemote::new);
    let remote = remote
        .as_ref()
        .map(|r| r as &dyn skill_studio_core::pack::PackRemote);
    let correlation = CorrelationId(ulid::Ulid::generate().to_string());
    // A remote check runs git; Ctrl-C must stop it and remove its clones.
    let ctx = if args.remote {
        OpContext::with_cancel(correlation, interrupt_flag())
    } else {
        OpContext::uncancellable(correlation)
    };
    let finish_pack = |result, request: &serde_json::Value| {
        let envelope = ResultEnvelope::from_result(operation, &rt.scope, &ctx, result);
        finish_view(&envelope, &view, request, json, time, |envelope| {
            output::print_data(envelope, view.limit, |data, view| {
                lists_text::packs_text(data, operation == Operation::PackShow, view)
            });
        })
    };
    if let Some(source) = source {
        let request = PackShowRequest {
            source,
            project_path: args.project_path,
            remote: args.remote,
        };
        finish_pack(
            ops::pack_show(&rt, &ctx, &request, remote),
            &serde_json::json!(request),
        )
    } else {
        let request = PackListRequest {
            project_path: args.project_path,
            remote: args.remote,
        };
        finish_pack(
            ops::pack_list(&rt, &ctx, &request, remote),
            &serde_json::json!(request),
        )
    }
}

/// `pack list` and `pack show` as MCP answers: `packs` from local files, or
/// `check_updates` with `--remote`.
fn run_packs_json(
    source: Option<String>,
    args: PackArgs,
    operation: Operation,
    time: bool,
) -> ExitCode {
    use skill_studio_host::agent_report_reads::packs_answer;
    let detail = args.answer.format.detail.unwrap_or_default();
    let project_path = args.project_path.clone();
    let read = CompactCall {
        project: args.project_path.as_deref(),
        remote: args.remote,
        ..CompactCall::local(&args.scope, operation, args.answer, time)
    };
    if args.remote {
        let request = CheckUpdatesRequest {
            pack: Some(source.unwrap_or_else(|| "*".to_owned())),
            project_path,
            detail,
            ..Default::default()
        };
        return read.check_updates(&request);
    }
    let request = PacksRequest {
        source,
        project_path,
        detail,
        ..Default::default()
    };
    read.run(&("packs", &request), |rt, ctx| {
        let answer = packs_answer(rt, ctx, &request)?;
        match &request.source {
            Some(source) if answer.count == 0 => Err(skill_studio_core::pack::no_pack(source)),
            _ => Ok(answer),
        }
    })
}

/// `pack add`, `pack update`, `update` and `pack remove` as MCP answers.
fn run_pack_change_json(action: PackCommand, only: Vec<String>, time: bool) -> ExitCode {
    match action {
        PackCommand::Add {
            source,
            skills,
            ref_pin,
            harnesses,
            args,
        } => {
            let request = parse_agents(&harnesses).map(|agents| InstallSkillsRequest {
                pack: Some(source),
                skills,
                ref_pin,
                agents,
                project_path: args.project_path.clone(),
                dry_run: args.dry_run,
                detail: args.detail(),
                ..InstallSkillsRequest::default()
            });
            args.compact(Operation::PackAdd, time).install(request)
        }
        PackCommand::Update {
            source,
            all,
            overwrite_edits,
            allow_reported_source,
            args,
        } => {
            let request = UpdateSkillsRequest {
                skills: only,
                pack: source,
                all,
                overwrite_edits,
                allow_reported_source,
                detail: args.detail(),
                dry_run: args.dry_run,
                project_path: args.project_path.clone(),
            };
            args.compact(Operation::PackUpdate, time)
                .apply_planned(|rt, ctx| update_skills::update(rt, ctx, &request))
        }
        PackCommand::Remove { source, args } => {
            let request = RemovePackRequest {
                pack: source,
                project_path: args.project_path.clone(),
                detail: args.detail(),
                dry_run: args.dry_run,
            };
            args.compact(Operation::PackRemove, time)
                .apply(&request, writes::remove_pack)
        }
        _ => unreachable!("has no compact answer"),
    }
}

/// `only` narrows an update to skills by name. Empty: every skill.
fn run_pack_action(action: PackCommand, only: Vec<String>, time: bool) -> ExitCode {
    use skill_studio_core::pack_action::{
        PackActionReport, PackAddRequest, PackRemoveRequest, PackSwitchSourceRequest,
        PackUpdateRequest,
    };
    let (operation, parts) = match &action {
        PackCommand::Add { args, .. }
        | PackCommand::Update { args, .. }
        | PackCommand::Remove { args, .. }
            if args.format.is_compact() =>
        {
            return run_pack_change_json(action, only, time)
        }
        PackCommand::Restore { args, .. } => (Operation::PackRestore, args.parts()),
        PackCommand::Add { args, .. } => (Operation::PackAdd, args.parts()),
        PackCommand::Update { args, .. } => (Operation::PackUpdate, args.parts()),
        PackCommand::Remove { args, .. } => (Operation::PackRemove, args.parts()),
        PackCommand::SwitchSource { args, .. } => (Operation::PackSwitchSource, args.parts()),
        PackCommand::List { .. } | PackCommand::Show { .. } | PackCommand::Export { .. } => {
            unreachable!("handled by run_pack")
        }
    };
    let (scope, project_path, dry_run, json) = parts;
    let project_path = project_path.cloned().or_else(|| {
        matches!(action, PackCommand::Restore { .. })
            .then(std::env::current_dir)
            .and_then(Result::ok)
    });
    let rt = match build_runtime_write_with_project::<PackActionReport>(
        scope,
        operation,
        json,
        project_path.as_deref(),
    ) {
        Ok(rt) => rt,
        Err(code) => return code,
    };
    let can_allow = matches!(action, PackCommand::Update { .. });
    let ctx = OpContext::uncancellable(CorrelationId(ulid::Ulid::generate().to_string()));
    let result = match action {
        PackCommand::Restore { agents, .. } => parse_agents(&agents).and_then(|agents| {
            let project_path = project_path.ok_or_else(|| {
                skill_studio_core::CoreError::new(
                    skill_studio_core::ErrorCode::InvalidScope,
                    "Could not resolve the current project folder",
                )
            })?;
            skill_studio_host::pack_restore(
                &rt,
                &ctx,
                &skill_studio_core::pack_restore::PackRestoreRequest {
                    project_path,
                    agents,
                    dry_run,
                },
            )
        }),
        PackCommand::Add {
            source,
            skills,
            ref_pin,
            harnesses,
            ..
        } => parse_agents(&harnesses).and_then(|harnesses| {
            let remote = rt
                .ports
                .spawner
                .clone()
                .map(skill_studio_host::GitPackRemote::new);
            ops::pack_add(
                &rt,
                &ctx,
                &PackAddRequest {
                    source,
                    skills,
                    ref_pin,
                    harnesses,
                    project_path,
                    dry_run,
                },
                remote
                    .as_ref()
                    .map(|r| r as &dyn skill_studio_core::pack::PackRemote),
            )
        }),
        PackCommand::Update {
            source,
            all,
            overwrite_edits,
            allow_reported_source,
            ..
        } => ops::pack_update(
            &rt,
            &ctx,
            &PackUpdateRequest {
                source,
                all,
                skills: only,
                project_path,
                dry_run,
                overwrite_edits,
                allow_reported_source,
            },
        ),
        PackCommand::Remove { source, .. } => ops::pack_remove(
            &rt,
            &ctx,
            &PackRemoveRequest {
                source,
                project_path,
                dry_run,
            },
        ),
        PackCommand::SwitchSource {
            source, to, skills, ..
        } => ops::pack_switch_source(
            &rt,
            &ctx,
            &PackSwitchSourceRequest {
                source,
                to,
                skills,
                project_path,
                dry_run,
            },
        ),
        PackCommand::List { .. } | PackCommand::Show { .. } | PackCommand::Export { .. } => {
            unreachable!("handled by run_pack")
        }
    };
    let envelope = ResultEnvelope::from_result(operation, &rt.scope, &ctx, result);
    let exit = finish_change(
        &rt,
        &ctx,
        &envelope,
        json,
        time,
        receipts_text::pack_changed,
    );
    if can_allow {
        say_how_to_allow(json, &envelope.errors);
    }
    exit
}

fn run_pack_export(
    dir: PathBuf,
    skills: Vec<String>,
    source: Option<String>,
    args: &PackChangeArgs,
    time: bool,
) -> ExitCode {
    use skill_studio_core::pack_export::{PackExportReport, PackExportRequest};
    // The core takes an absolute folder; a relative one is the user's
    // current folder.
    let dir = if dir.is_absolute() {
        dir
    } else {
        std::env::current_dir().map_or(dir.clone(), |cwd| cwd.join(&dir))
    };
    let pack = PackExportRequest {
        dir,
        skills,
        source,
        project_path: args.project_path.clone(),
        dry_run: args.dry_run,
    };
    if args.format.is_compact() {
        let detail = args.detail();
        let request = ExportPackRequest { pack, detail };
        return args
            .compact(Operation::PackExport, time)
            .apply_planned(|rt, ctx| export_pack(rt, ctx, &request));
    }
    let (scope, project_path, _, json) = args.parts();
    let rt = match build_runtime_write_with_project::<PackExportReport>(
        scope,
        Operation::PackExport,
        json,
        project_path.map(PathBuf::as_path),
    ) {
        Ok(rt) => rt,
        Err(code) => return code,
    };
    let ctx = OpContext::uncancellable(CorrelationId(ulid::Ulid::generate().to_string()));
    let result = ops::pack_export(&rt, &ctx, &pack);
    let envelope = ResultEnvelope::from_result(Operation::PackExport, &rt.scope, &ctx, result);
    finish(&envelope, json, time, |envelope| {
        output::print_data(envelope, None, receipts_text::pack_export_text);
    })
}

fn run_recovery(action: RecoveryCommand, time: bool) -> ExitCode {
    use skill_studio_core::ops_recovery::{
        RecoveryDropOutcome, RecoveryDropRequest, RecoveryReport,
    };
    let ctx = OpContext::uncancellable(CorrelationId(ulid::Ulid::generate().to_string()));
    match action {
        RecoveryCommand::List { scope, view, json } => {
            limit_needs_json("recovery list", view.limit, json);
            let rt = match build_runtime::<RecoveryReport>(&scope, Operation::RecoveryList, json) {
                Ok(rt) => rt,
                Err(code) => return code,
            };
            let result = ops::recovery_list(&rt, &ctx);
            let envelope =
                ResultEnvelope::from_result(Operation::RecoveryList, &rt.scope, &ctx, result);
            finish_view(&envelope, &view.into(), &(), json, time, |envelope| {
                output::print_data(envelope, None, receipts_text::recovery_text);
            })
        }
        RecoveryCommand::Drop {
            plan_id,
            scope,
            json,
        } => {
            let rt = match build_runtime_write::<RecoveryDropOutcome>(
                &scope,
                Operation::RecoveryDrop,
                json,
            ) {
                Ok(rt) => rt,
                Err(code) => return code,
            };
            let req = RecoveryDropRequest {
                plan_id: skill_studio_core::identity::PlanId(plan_id),
            };
            let result = ops::recovery_drop(&rt, &ctx, &req);
            let envelope =
                ResultEnvelope::from_result(Operation::RecoveryDrop, &rt.scope, &ctx, result);
            finish_change(&rt, &ctx, &envelope, json, time, |outcome, view| {
                let left = ops::recovery_list(&rt, &ctx).ok();
                receipts_text::recovery_dropped(outcome, left.as_ref(), view)
            })
        }
    }
}

fn run_review(action: ReviewCommand, time: bool) -> ExitCode {
    use skill_studio_core::review::{ReviewOutcome, ReviewRequest};
    let (scope, skill, date, write) = match action {
        ReviewCommand::Set {
            skill,
            date,
            scope,
            write,
        } => (scope, skill, Some(date), write),
        ReviewCommand::Clear {
            skill,
            scope,
            write,
        } => (scope, skill, None, write),
        ReviewCommand::Due { args } => return run_review_due(&args, time),
    };
    if write.format.is_compact() {
        let request = SetReviewRequest {
            skills: vec![skill],
            date: date.unwrap_or_else(|| "none".to_owned()),
            detail: write.format.detail.unwrap_or_default(),
            dry_run: write.dry_run,
        };
        return CompactCall::write(&scope, Operation::Review, write, time)
            .apply(&request, skill_writes::set_review);
    }
    let json = write.envelope(None);
    let req = ReviewRequest { skill, date };
    let rt = match build_runtime_write::<ReviewOutcome>(&scope, Operation::Review, json) {
        Ok(rt) => rt,
        Err(code) => return code,
    };
    let ctx = OpContext::uncancellable(CorrelationId(ulid::Ulid::generate().to_string()));
    let result = ops::review(&rt, &ctx, &req);
    let envelope = ResultEnvelope::from_result(Operation::Review, &rt.scope, &ctx, result);
    finish_change(&rt, &ctx, &envelope, json, time, receipts_text::reviewed)
}

fn run_review_due(args: &ReviewArgs, time: bool) -> ExitCode {
    let ReviewArgs { scope, json } = args;
    let json = *json;
    let rt = match build_runtime::<skill_studio_core::review::ReviewDueReport>(
        scope,
        Operation::ReviewDue,
        json,
    ) {
        Ok(rt) => rt,
        Err(code) => return code,
    };
    let ctx = OpContext::uncancellable(CorrelationId(ulid::Ulid::generate().to_string()));
    let result =
        skill_studio_host::review_due_report(&rt, &ctx, scope.desktop_usage_cache().as_deref());
    let envelope = ResultEnvelope::from_result(Operation::ReviewDue, &rt.scope, &ctx, result);
    finish(&envelope, json, time, |envelope| {
        output::print_data(envelope, None, receipts_text::review_due_text);
    })
}

fn run_library(
    scope: &ScopeArgs,
    request: &skill_studio_core::library::LibraryRequest,
    view: &ViewRequest,
    json: bool,
    time: bool,
) -> ExitCode {
    let rt = match build_runtime::<skill_studio_core::library::LibraryReport>(
        scope,
        Operation::Library,
        json,
    ) {
        Ok(rt) => rt,
        Err(code) => return code,
    };
    let ctx = OpContext::uncancellable(CorrelationId(ulid::Ulid::generate().to_string()));
    let result = skill_studio_host::library_report(
        &rt,
        &ctx,
        request,
        scope.desktop_usage_cache().as_deref(),
    );
    let envelope = ResultEnvelope::from_result(Operation::Library, &rt.scope, &ctx, result);
    finish_view(&envelope, view, request, json, time, |envelope| {
        output::print_data(envelope, view.limit, |data, view| {
            let text = lists_text::library_text(data, request, view);
            let asked = request.skills.iter().cloned().map(SkillName);
            let missing: Vec<SkillName> = asked
                .filter(|name| !data.rows.iter().any(|row| row.name == name.0))
                .collect();
            if missing.is_empty() {
                return text;
            }
            let every = ops::scan(&rt, &ctx, &ScanRequest::default()).ok();
            let lines = missing_names(every.as_ref(), &missing, view);
            let installed = |name: &SkillName| {
                let mut skills = every.iter().flat_map(|all| &all.skills);
                skills.any(|skill| skill.name == *name)
            };
            if data.rows.is_empty() && !missing.iter().any(installed) {
                lines
            } else {
                with_missing(text, &lines)
            }
        });
    })
}
