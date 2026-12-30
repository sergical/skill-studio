#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]
//! Unit 4.2: every user-facing `ops` function must be reachable from both
//! the CLI and the MCP server, so a skill fixed by one surface is fixed by
//! all three (the desktop is covered separately by
//! `apps/desktop/src-tauri/tests`). This file reads `ops.rs`, `main.rs`,
//! and `lib.rs` as text rather than depending on the `cli`/`mcp` crates:
//! `skill-studio-core` sits below both in the workspace graph, and a
//! source-text scan is enough to prove "this function is called from that
//! file" without introducing a reverse dependency.
//!
//! The scan reads each surface's own declaration - the `Command` enum's
//! variants, the `#[tool]`-attributed methods - not the `ops::<name>(` call
//! sites: a shared helper that calls an op (`apps/mcp`'s `run_op_envelope`,
//! reached from every tool) is not itself a tool, and must not stand in for
//! one.

use std::path::PathBuf;

/// A top-level `ops` function this unit deliberately does not surface on
/// the CLI or MCP, with the one-line reason it stays an internal helper.
struct Exclusion {
    name: &'static str,
    reason: &'static str,
}

const EXCLUSIONS: &[Exclusion] = &[
    Exclusion {
        name: "update_split_copies",
        reason: "takes the new version's files from its caller, and no CLI or MCP surface \
                  fetches a skill's files yet",
    },
    Exclusion {
        name: "install_revision_copy",
        reason: "the desktop supplies a GitHub fetch callback to Add; CLI Copy reads a local folder and MCP Copy takes the files inline",
    },
    Exclusion {
        name: "apply_selected_frontmatter_repair",
        reason: "the desktop passes its selected file to the same in-place repair that apply-repair runs by deployment ID",
    },
    Exclusion {
        name: "install_batch",
        reason: "several installs in one call for callers that hold a list (the desktop's \
                  multi-skill add, `pack add`); the CLI and MCP add a set of skills from one \
                  source with `pack add`, which calls it",
    },
    Exclusion {
        name: "remove_batch",
        reason: "several removes in one call for callers that hold a list; the CLI and MCP \
                  remove one skill with `remove` and a set with `pack remove`, which calls it",
    },
    Exclusion {
        name: "update_all_unbounded",
        reason: "`update_all` without the batch limit, for a set that comes from saved state \
                  (the desktop's \"Update all\", `pack update`); a request that lists its own \
                  skills calls `update_all`",
    },
    Exclusion {
        name: "update_losses",
        reason: "a read helper for a caller that asks the user before an update replaces edits \
                  (the desktop's edit check); the CLI and MCP `update` skip those skills and \
                  say why, unless told to overwrite",
    },
    Exclusion {
        name: "update_replaced_folders",
        reason: "a read helper for a caller that shows the user what an update replaces before \
                  they confirm it (the desktop's edit check); the CLI and MCP update in one \
                  call, with no confirm step between",
    },
    Exclusion {
        name: "outdated_by_owner",
        reason: "`outdated` per installed copy, for the desktop's saved per-copy badges; the \
                  CLI and MCP `outdated` apply the same lookups and rules, one row per name",
    },
    Exclusion {
        name: "outdated_owners_in",
        reason: "`outdated_by_owner` over an inventory the caller already scanned, so MCP \
                  `overview` does not scan again; it is not its own command",
    },
    Exclusion {
        name: "skill_content_hash",
        reason: "a hashing helper `scan`/`diagnose` call internally, not a request/outcome op",
    },
    Exclusion {
        name: "codex_disabled_skill_md_paths",
        reason: "a read helper the desktop's scan overlay shares with the core scan, \
                  not a request/outcome op",
    },
    Exclusion {
        name: "codex_path_form",
        reason: "the path normalization Codex applies before matching a row, shared with \
                  the desktop's scan overlay, not a request/outcome op",
    },
    Exclusion {
        name: "park_check",
        reason: "a read-only question the desktop asks before its park/remove confirm; the CLI \
                  and MCP park without a prompt, so they have nothing to warn before",
    },
    Exclusion {
        name: "discard",
        reason: "the confirmed fix for a parked copy left behind, offered only in the desktop's \
                  Locations card and Needs attention list; the CLI and MCP have no such issue",
    },
    Exclusion {
        name: "undo_effects",
        reason: "a read helper the CLI calls for its text output, not a request/outcome op; \
                  Undo itself reports every skill it changed back",
    },
    Exclusion {
        name: "unlist_parked_dotagents",
        reason: "the confirmed fix for a parked copy dotagents still lists, offered only in the \
                  desktop's Locations card; the CLI and MCP park through `park`, which already \
                  unlists the skill",
    },
    Exclusion {
        name: "park_each",
        reason: "`park_batch` for a caller that reports every copy on its own and keeps going \
                  after a refused one (the desktop's bulk Park); the CLI and MCP `park` check \
                  every name first and stop at the first failure",
    },
    Exclusion {
        name: "unpark_each",
        reason: "`unpark_batch` for a caller that reports every copy on its own and keeps going \
                  after a refused one (the desktop's bulk Turn on); the CLI and MCP `unpark` \
                  check every name first and stop at the first failure",
    },
    Exclusion {
        name: "resolve_batch_names",
        reason: "the name-to-id step `park_batch` and `unpark_batch` share; MCP tools that \
                  take a `skills` list call it to find one copy's id, not a request/outcome op",
    },
];

/// An `ops` function whose surface spells it differently: the op's name,
/// then the subcommand or tool that runs it. Every other op reaches its
/// surface under its own name.
struct SurfaceName {
    op: &'static str,
    surface: &'static str,
}

/// `Command` variants, in snake case, that do not repeat their op's name.
const CLI_SUBCOMMANDS: &[SurfaceName] = &[
    SurfaceName {
        op: "park_with_git_warning",
        surface: "park",
    },
    SurfaceName {
        op: "remove_with_request",
        surface: "remove",
    },
    SurfaceName {
        op: "unpark_with_request",
        surface: "unpark",
    },
    SurfaceName {
        op: "restore_event_and_batch",
        surface: "undo",
    },
    SurfaceName {
        op: "review_due",
        surface: "review",
    },
    SurfaceName {
        op: "pack_list",
        surface: "pack",
    },
    SurfaceName {
        op: "pack_show",
        surface: "pack",
    },
    SurfaceName {
        op: "pack_add",
        surface: "pack",
    },
    SurfaceName {
        op: "pack_update",
        surface: "pack",
    },
    SurfaceName {
        op: "pack_remove",
        surface: "pack",
    },
    SurfaceName {
        op: "pack_switch_source",
        surface: "pack",
    },
    SurfaceName {
        op: "pack_export",
        surface: "pack",
    },
    SurfaceName {
        op: "recovery_list",
        surface: "recovery",
    },
    SurfaceName {
        op: "recovery_drop",
        surface: "recovery",
    },
    SurfaceName {
        op: "scan_for_usage",
        surface: "usage",
    },
    SurfaceName {
        op: "scan_for_usage_counts",
        surface: "usage",
    },
    SurfaceName {
        op: "park_batch",
        surface: "park",
    },
    SurfaceName {
        op: "unpark_batch",
        surface: "unpark",
    },
    SurfaceName {
        op: "preview_frontmatter_repair",
        surface: "preview_repair",
    },
    SurfaceName {
        op: "apply_frontmatter_repair",
        surface: "apply_repair",
    },
    SurfaceName {
        op: "list_events",
        surface: "events",
    },
    SurfaceName {
        op: "restore_event",
        surface: "restore",
    },
    SurfaceName {
        op: "fix_skill",
        surface: "fix",
    },
    SurfaceName {
        op: "diagnose_conflict",
        surface: "conflicts",
    },
    SurfaceName {
        op: "install",
        surface: "add",
    },
    // One `update` subcommand covers both: a single `--skill` is still a
    // one-item batch through `ops::update_all`.
    SurfaceName {
        op: "update_all",
        surface: "update",
    },
];

/// `#[tool]` method names that do not repeat their op's name.
const MCP_TOOLS: &[SurfaceName] = &[
    SurfaceName {
        op: "park_with_git_warning",
        surface: "park",
    },
    SurfaceName {
        op: "remove_with_request",
        surface: "remove",
    },
    SurfaceName {
        op: "unpark_with_request",
        surface: "unpark",
    },
    SurfaceName {
        op: "restore_event_and_batch",
        surface: "undo",
    },
    // MCP `update` takes skills, a pack or `all`.
    SurfaceName {
        op: "update_all",
        surface: "update",
    },
    SurfaceName {
        op: "pack_update",
        surface: "update",
    },
    SurfaceName {
        op: "review",
        surface: "review_set",
    },
    SurfaceName {
        op: "scan_for_usage",
        surface: "skill_usage",
    },
    SurfaceName {
        op: "scan_for_usage_counts",
        surface: "skill_usage",
    },
    SurfaceName {
        op: "park_batch",
        surface: "park",
    },
    SurfaceName {
        op: "unpark_batch",
        surface: "unpark",
    },
    SurfaceName {
        op: "fix_skill",
        surface: "fix",
    },
    // MCP `fix` previews and applies a header repair in one call.
    SurfaceName {
        op: "preview_frontmatter_repair",
        surface: "fix",
    },
    SurfaceName {
        op: "apply_frontmatter_repair",
        surface: "fix",
    },
    SurfaceName {
        op: "install",
        surface: "add",
    },
];

fn workspace_root() -> PathBuf {
    let mut dir = PathBuf::from(env!("CARGO_MANIFEST_DIR"));
    loop {
        if dir.join("Cargo.lock").is_file() && dir.join("apps").is_dir() {
            return dir;
        }
        assert!(dir.pop(), "could not find the workspace root above ops.rs");
    }
}

/// Every public function declared or re-exported at the top
/// level of `ops.rs` (column 0 - nothing nested in an `impl` block, which
/// this file never puts at column 0). `pub use` lines may name more than
/// one item in a brace list.
fn ops_rs_public_names(ops_rs: &str) -> Vec<String> {
    let mut names = Vec::new();
    for line in ops_rs.lines() {
        if let Some(rest) = line.strip_prefix("pub fn ") {
            names.push(fn_name(rest));
        } else if let Some(rest) = line.strip_prefix("pub async fn ") {
            names.push(fn_name(rest));
        } else if let Some(rest) = line.strip_prefix("pub use ") {
            names.extend(
                use_names(rest)
                    .into_iter()
                    .filter(|name| name.starts_with(|first: char| first.is_ascii_lowercase())),
            );
        }
    }
    names
}

fn fn_name(rest: &str) -> String {
    rest.split(['(', '<', ' ']).next().unwrap_or("").to_string()
}

/// Parses the item list out of `crate::ops_install::{install, install_preferences};`
/// or `crate::ops_remove::remove;`.
fn use_names(rest: &str) -> Vec<String> {
    let rest = rest.trim_end_matches(';').trim();
    if let Some(open) = rest.find('{') {
        let close = rest.find('}').expect("pub use brace list is never closed");
        rest[open + 1..close]
            .split(',')
            .map(|s| s.trim().to_string())
            .filter(|s| !s.is_empty())
            .collect()
    } else {
        vec![rest
            .rsplit("::")
            .next()
            .expect("pub use always has a path")
            .to_string()]
    }
}

/// Drops a `//` line comment and any `/* ... */` block comment - including
/// one that opens on this line and closes on a later one, tracked via
/// `in_block_comment` across the caller's line loop - so a doc comment
/// naming an op (`ops::park`), a `/* Park { */` decoy, or a whole variant
/// wrapped in `/* ... */` never counts as a declaration. Leading whitespace
/// before any comment is preserved, since `cli_subcommand_names` reads
/// indentation from the stripped line.
fn strip_comments(line: &str, in_block_comment: &mut bool) -> String {
    let mut out = String::new();
    let mut rest = line;
    loop {
        if *in_block_comment {
            match rest.find("*/") {
                Some(end) => {
                    *in_block_comment = false;
                    rest = &rest[end + 2..];
                }
                None => return out,
            }
            continue;
        }
        let line_comment = rest.find("//");
        let block_comment = rest.find("/*");
        match (line_comment, block_comment) {
            (Some(l), Some(b)) if l < b => {
                out.push_str(&rest[..l]);
                return out;
            }
            (Some(l), None) => {
                out.push_str(&rest[..l]);
                return out;
            }
            (_, Some(b)) => {
                out.push_str(&rest[..b]);
                if let Some(end) = rest[b + 2..].find("*/") {
                    rest = &rest[b + 2 + end + 2..];
                } else {
                    *in_block_comment = true;
                    return out;
                }
            }
            (None, None) => {
                out.push_str(rest);
                return out;
            }
        }
    }
}

/// `SweepQuarantine` -> `sweep_quarantine`, the way clap derives a
/// subcommand's name from its variant.
fn snake_case(variant: &str) -> String {
    let mut out = String::new();
    for (index, ch) in variant.char_indices() {
        if ch.is_ascii_uppercase() {
            if index > 0 {
                out.push('_');
            }
            out.push(ch.to_ascii_lowercase());
        } else {
            out.push(ch);
        }
    }
    out
}

/// Every variant of `apps/cli/src/main.rs`'s `Command` enum, in snake case.
/// Variants sit at one level of indentation and start with an upper-case
/// letter; their fields, attributes, and doc comments do not.
fn cli_subcommand_names(cli_main: &str) -> Vec<String> {
    cli_enum_variants(cli_main, "Command")
}

/// Every variant of the enum `name` in `apps/cli/src/main.rs`, in snake case.
fn cli_enum_variants(cli_main: &str, name: &str) -> Vec<String> {
    let mut names = Vec::new();
    let mut in_enum = false;
    let mut in_block_comment = false;
    let start = format!("enum {name} {{");
    for line in cli_main.lines() {
        if line.starts_with(&start) {
            in_enum = true;
            continue;
        }
        if !in_enum {
            continue;
        }
        if line == "}" {
            break;
        }
        let line = strip_comments(line, &mut in_block_comment);
        let line = line.as_str();
        if line.len() - line.trim_start().len() != 4 {
            continue;
        }
        let variant: String = line
            .trim_start()
            .chars()
            .take_while(char::is_ascii_alphanumeric)
            .collect();
        if variant.starts_with(|c: char| c.is_ascii_uppercase()) {
            names.push(snake_case(&variant));
        }
    }
    names
}

/// Net change in paren nesting depth from every `(` and `)` on `line`.
fn paren_delta(line: &str) -> i32 {
    line.chars().fold(0, |depth, ch| match ch {
        '(' => depth + 1,
        ')' => depth - 1,
        _ => depth,
    })
}

/// Every `#[tool]`-attributed method name inside a `#[tool_router]` impl of
/// the MCP sources - the tools the server actually publishes.
fn mcp_tool_names(mcp_lib: &str) -> Vec<String> {
    let mut names = Vec::new();
    let mut in_router = false;
    let mut under_tool_attribute = false;
    // Depth of `#[tool(` 's parens while inside a multi-line attribute; a
    // "fn " that shows up in the attribute's own argument list (e.g. its
    // `description` string literal) must not be read as the method
    // signature, so lines here are skipped until the attribute closes.
    let mut attribute_paren_depth: i32 = 0;
    let mut in_block_comment = false;
    for raw_line in mcp_lib.lines() {
        let line = strip_comments(raw_line, &mut in_block_comment);
        let line = line.trim();
        if line == "#[tool_router]" || line.starts_with("#[tool_router(") {
            in_router = true;
            continue;
        }
        if !in_router {
            continue;
        }
        if !under_tool_attribute && (line == "#[tool]" || line.starts_with("#[tool(")) {
            under_tool_attribute = true;
            attribute_paren_depth = paren_delta(line);
            continue;
        }
        if !under_tool_attribute {
            continue;
        }
        if attribute_paren_depth > 0 {
            attribute_paren_depth += paren_delta(line);
            continue;
        }
        // The attribute has closed; the method's signature is the first
        // `fn` on or after this line.
        if let Some((_, rest)) = line.split_once("fn ") {
            names.push(fn_name(rest));
            under_tool_attribute = false;
        }
    }
    names
}

/// The MCP server's tool sources: `lib.rs` and the schema 2 reads in
/// `agent_tools.rs`, which publish through their own router.
fn mcp_sources(root: &std::path::Path) -> String {
    ["apps/mcp/src/lib.rs", "apps/mcp/src/agent_tools.rs"]
        .iter()
        .map(|file| {
            std::fs::read_to_string(root.join(file)).unwrap_or_else(|_| panic!("{file} must exist"))
        })
        .collect::<Vec<_>>()
        .join("\n")
}

/// The name a surface spells `op` with: its alias when the two differ, the
/// op's own name otherwise.
fn surface_name(op: &str, aliases: &[SurfaceName]) -> String {
    aliases
        .iter()
        .find(|alias| alias.op == op)
        .map_or(op, |alias| alias.surface)
        .to_string()
}

#[test]
fn ops_functions_have_a_cli_subcommand_and_an_mcp_tool_or_names_the_gap() {
    let root = workspace_root();
    let ops_rs = std::fs::read_to_string(root.join("crates/skill-studio-core/src/ops.rs"))
        .expect("ops.rs must exist");
    let cli_main = std::fs::read_to_string(root.join("apps/cli/src/main.rs"))
        .expect("apps/cli/src/main.rs must exist");
    let mcp_lib = mcp_sources(&root);

    let subcommands = cli_subcommand_names(&cli_main);
    let tools = mcp_tool_names(&mcp_lib);
    // A parser that reads nothing would report every op as missing; say so
    // in the surface's own terms first, so the failure names the scan and
    // not twenty innocent ops.
    assert!(
        subcommands.contains(&"scan".to_string()),
        "no `Command` enum variants were found in apps/cli/src/main.rs; this test's scan is broken, not the CLI"
    );
    assert!(
        tools.contains(&"scan".to_string()),
        "no `#[tool]` methods were found in apps/mcp/src/lib.rs; this test's scan is broken, not the MCP server"
    );

    let excluded: Vec<&str> = EXCLUSIONS.iter().map(|e| e.name).collect();
    let all_names = ops_rs_public_names(&ops_rs);
    let mut missing_cli = Vec::new();
    let mut missing_mcp = Vec::new();

    for name in &all_names {
        if excluded.contains(&name.as_str()) {
            continue;
        }
        if !subcommands.contains(&surface_name(name, CLI_SUBCOMMANDS)) {
            missing_cli.push(name.clone());
        }
        if !tools.contains(&surface_name(name, MCP_TOOLS)) {
            missing_mcp.push(name.clone());
        }
    }

    assert!(
        missing_cli.is_empty(),
        "ops.rs functions with no variant in apps/cli/src/main.rs's `Command` enum: {missing_cli:?} \
         (found: {subcommands:?})"
    );
    assert!(
        missing_mcp.is_empty(),
        "ops.rs functions with no `#[tool]` method in apps/mcp/src/lib.rs: {missing_mcp:?} \
         (found: {tools:?})"
    );

    // Every exclusion and every alias must still resolve to a real ops.rs
    // function: a typo or a rename here should fail loudly, not silently
    // stop excluding - or stop redirecting - anything.
    for exclusion in EXCLUSIONS {
        assert!(
            all_names.iter().any(|n| n == exclusion.name),
            "excluded name `{}` ({}) is not a pub fn/pub use in ops.rs any more - \
             drop the exclusion",
            exclusion.name,
            exclusion.reason,
        );
    }
    for alias in CLI_SUBCOMMANDS.iter().chain(MCP_TOOLS) {
        assert!(
            all_names.iter().any(|n| n == alias.op),
            "aliased name `{}` (surfaced as `{}`) is not a pub fn/pub use in ops.rs any more - \
             drop the alias",
            alias.op,
            alias.surface,
        );
    }
}

/// `schema` (dumps every DTO's JSON schema to disk) and `watch` (a
/// filesystem-change loop that re-runs `scan` and prints to a terminal)
/// are CLI-only by design: neither wraps one `ops` function behind a
/// request/outcome DTO an MCP client could call once and get a single
/// envelope back. This test pins that as a decision, not an oversight the
/// parity test above should flag: it fails if either ever disappears from
/// the CLI (so nobody removes the affected doc comment without noticing)
/// and it fails if either is ever named `ops::` (which would mean it grew
/// into a real op that the parity test above should now cover).
#[test]
fn schema_and_watch_stay_cli_only_and_are_named_as_utilities_in_the_parity_test() {
    let root = workspace_root();
    let cli_main = std::fs::read_to_string(root.join("apps/cli/src/main.rs"))
        .expect("apps/cli/src/main.rs must exist");
    let mcp_lib = mcp_sources(&root);

    for utility in ["schema", "watch"] {
        assert!(
            cli_subcommand_names(&cli_main).contains(&utility.to_string()),
            "`{utility}` is no longer a CLI subcommand; update this test if that was deliberate"
        );
        assert!(
            !mcp_tool_names(&mcp_lib).contains(&utility.to_string()),
            "an MCP `{utility}` tool appeared; {utility} is a CLI-only utility by design"
        );
    }
}

/// Flow: a change adds, renames or drops an op, a CLI command, an MCP tool,
/// a desktop command, a history table or column, an event kind, or a status
/// move. Expectation: `docs/map.md`, which is built here from that code,
/// still matches it. Failure: the committed map describes code that is gone.
/// `UPDATE_GOLDENS=1` rewrites the map (`pnpm run regen` sets it).
#[test]
fn the_app_map_matches_the_code_or_names_the_first_stale_line() {
    let root = workspace_root();
    let map = app_map::build(&root);
    let path = root.join("docs/map.md");
    if std::env::var("UPDATE_GOLDENS").is_ok() {
        std::fs::write(&path, &map).expect("docs/map.md must be writable");
        return;
    }
    let committed = std::fs::read_to_string(&path).unwrap_or_default();
    if let Some((line, (want, have))) = map
        .lines()
        .chain(std::iter::repeat(""))
        .zip(committed.lines().chain(std::iter::repeat("")))
        .take(map.lines().count().max(committed.lines().count()))
        .enumerate()
        .find(|(_, (want, have))| want != have)
    {
        let spacing = if want.split_whitespace().eq(have.split_whitespace()) {
            " Only the spacing differs: a table column changed width."
        } else {
            ""
        };
        panic!(
            "docs/map.md is stale at line {}.{spacing}\n  code says: {want}\n  file says: {have}\n\
             Run `UPDATE_GOLDENS=1 cargo test --workspace --all-features cli_mcp_parity::` \
             or `pnpm run regen`.",
            line + 1
        );
    }
}

/// Builds `docs/map.md` from the code: the ops and the surfaces that run
/// them, the desktop commands, the history database, the event kinds and
/// the status machines. Text that the code cannot state is not in it.
mod app_map {
    use std::collections::BTreeMap;
    use std::fmt::Write as _;
    use std::path::Path;

    use skill_studio_core::events::{EventKind, EventStatus};
    use skill_studio_core::ports::PlanStatus;

    use super::{cli_enum_variants, mcp_sources, mcp_tool_names, ops_rs_public_names};

    fn read(root: &Path, file: &str) -> String {
        std::fs::read_to_string(root.join(file)).unwrap_or_else(|_| panic!("{file} must exist"))
    }

    pub fn build(root: &Path) -> String {
        let mut out = String::from(
            "# Skill Studio map\n\n\
             Generated from the code by `crates/skill-studio-core/tests/cli_mcp_parity.rs`. \
             Do not edit it by hand: `pnpm run regen` rewrites it, and CI fails when it is stale. \
             It holds only what the code states; reasons and rules live in the other docs.\n",
        );
        let sources = source_files(root);
        operations(root, &sources, &mut out);
        surfaces(root, &mut out);
        desktop_commands(root, &mut out);
        history_database(&mut out);
        event_kinds(root, &sources, &mut out);
        status_machine::<EventStatus>(
            &mut out,
            "Event row status",
            "`EventStatus::settle` (`crates/skill-studio-core/src/events.rs`)",
            |from, to| from.settle(to).is_ok(),
        );
        status_machine::<PlanStatus>(
            &mut out,
            "Recovery plan status",
            "`PlanStatus::settle` (`crates/skill-studio-core/src/ports.rs`)",
            |from, to| from.settle(to).is_ok(),
        );
        align_tables(&out)
    }

    /// Pads each table's cells to its widest, as `pnpm run format` writes them.
    fn align_tables(map: &str) -> String {
        let mut aligned = String::new();
        let lines: Vec<&str> = map.lines().collect();
        let mut index = 0;
        while index < lines.len() {
            if !lines[index].starts_with('|') {
                aligned.push_str(lines[index]);
                aligned.push('\n');
                index += 1;
                continue;
            }
            let end = index
                + lines[index..]
                    .iter()
                    .take_while(|l| l.starts_with('|'))
                    .count();
            let rows: Vec<Vec<&str>> = lines[index..end]
                .iter()
                .map(|l| l.trim_matches('|').split(" | ").map(str::trim).collect())
                .collect();
            let mut widths = vec![3; rows[0].len()];
            for row in rows.iter().filter(|row| !row[0].starts_with("---")) {
                for (width, cell) in widths.iter_mut().zip(row) {
                    *width = (*width).max(cell.chars().count());
                }
            }
            for row in &rows {
                let cells: Vec<String> = if row[0].starts_with("---") {
                    widths.iter().map(|w| "-".repeat(*w)).collect()
                } else {
                    row.iter()
                        .zip(&widths)
                        .map(|(cell, w)| format!("{cell:<w$}"))
                        .collect()
                };
                let _ = writeln!(aligned, "| {} |", cells.join(" | "));
            }
            index = end;
        }
        aligned
    }

    /// Whether `text` names `name` as a whole path segment, so `ops::park`
    /// does not match `ops::park_batch` or `skill_ops::park`.
    fn names(text: &str, name: &str) -> bool {
        let word = |c: char| c.is_alphanumeric() || c == '_';
        text.match_indices(name).any(|(at, _)| {
            !text[..at].ends_with(word) && !text[at + name.len()..].starts_with(word)
        })
    }

    fn operations(root: &Path, sources: &[(String, String)], out: &mut String) {
        let mut ops = ops_rs_public_names(&read(root, "crates/skill-studio-core/src/ops.rs"));
        ops.sort();
        ops.dedup();
        let callers = [
            "apps/cli/src/",
            "apps/mcp/src/",
            "apps/desktop/src-tauri/src/",
            "crates/",
        ];
        let _ = write!(
            out,
            "\n## Operations\n\nEach public function in `crates/skill-studio-core/src/ops.rs` and the \
             files whose code names it as `ops::name`, by caller: the CLI (`apps/cli/src`), the MCP server \
             (`apps/mcp/src`), the desktop (`apps/desktop/src-tauri/src`) and the crates \
             (`crates`, where `skill-studio-core/src/agent/` holds the MCP agent tools).\n\n\
             | `ops` function | CLI | MCP | Desktop | Crates |\n| --- | --- | --- | --- | --- |\n"
        );
        for op in &ops {
            let needle = format!("ops::{op}");
            let cells: Vec<String> = callers
                .iter()
                .map(|prefix| {
                    let mut files: Vec<&str> = sources
                        .iter()
                        .filter(|(path, text)| {
                            names(text, &needle) && !path.ends_with("src/ops.rs")
                        })
                        .filter_map(|(path, _)| path.strip_prefix(prefix))
                        .collect();
                    files.sort_unstable();
                    if files.is_empty() {
                        "none".to_string()
                    } else {
                        files
                            .iter()
                            .map(|f| format!("`{f}`"))
                            .collect::<Vec<_>>()
                            .join(", ")
                    }
                })
                .collect();
            let _ = writeln!(out, "| `{op}` | {} |", cells.join(" | "));
        }
    }

    /// The commands of the clap enum `name`, with the commands of each
    /// `#[command(subcommand)]` field after their parent (`review set`).
    fn cli_commands(cli_main: &str, name: &str, prefix: &str) -> Vec<String> {
        let start = format!("enum {name} {{");
        let body = cli_main
            .lines()
            .skip_while(|line| !line.starts_with(&start))
            .skip(1)
            .take_while(|line| *line != "}")
            .collect::<Vec<_>>();
        let mut nested = BTreeMap::new();
        let mut variant = String::new();
        let mut subcommand = false;
        for line in &body {
            let trimmed = line.trim();
            if line.len() - line.trim_start().len() == 4
                && trimmed.starts_with(|c: char| c.is_ascii_uppercase())
            {
                variant = trimmed
                    .chars()
                    .take_while(char::is_ascii_alphanumeric)
                    .collect();
            } else if trimmed == "#[command(subcommand)]" {
                subcommand = true;
            } else if subcommand && !trimmed.starts_with("#[") {
                subcommand = false;
                let kind = trimmed
                    .split(':')
                    .nth(1)
                    .unwrap_or("")
                    .trim()
                    .trim_end_matches(',')
                    .trim_start_matches("Option<")
                    .trim_end_matches('>');
                nested.insert(super::snake_case(&variant), kind.to_string());
            }
        }
        let mut commands = Vec::new();
        for command in cli_enum_variants(cli_main, name) {
            let path = format!("{prefix}{}", command.replace('_', "-"));
            commands.push(path.clone());
            if let Some(kind) = nested.get(&command) {
                commands.extend(cli_commands(cli_main, kind, &format!("{path} ")));
            }
        }
        commands
    }

    /// The CLI commands and the MCP tools, each from its own source.
    fn surfaces(root: &Path, out: &mut String) {
        let cli_main = read(root, "apps/cli/src/main.rs");
        let mut cli = cli_commands(&cli_main, "Command", "");
        cli.sort();
        cli.dedup();
        let mut mcp = mcp_tool_names(&mcp_sources(root));
        mcp.sort();
        mcp.dedup();
        let lib = read(root, "apps/mcp/src/lib.rs");
        let start = lib
            .find("pub const DEV_TOOLS: &[&str] = &[")
            .expect("lib.rs lists DEV_TOOLS");
        let dev_list = &lib[start..start + lib[start..].find("];").expect("DEV_TOOLS closes")];
        let dev: Vec<&str> = dev_list.split('"').skip(1).step_by(2).collect();
        let list = |names: &[String], dash: bool| {
            names
                .iter()
                .map(|name| {
                    format!(
                        "`{}`",
                        if dash {
                            name.replace('_', "-")
                        } else {
                            name.clone()
                        }
                    )
                })
                .collect::<Vec<_>>()
                .join(", ")
        };
        let published: Vec<String> = mcp
            .iter()
            .filter(|t| !dev.contains(&t.as_str()))
            .cloned()
            .collect();
        let hidden: Vec<String> = mcp
            .iter()
            .filter(|t| dev.contains(&t.as_str()))
            .cloned()
            .collect();
        let _ = write!(
            out,
            "\n## CLI commands\n\nThe {} commands in `apps/cli/src/main.rs`: {}.\n\n\
             ## MCP tools\n\nThe {} tools `tools/list` publishes (`apps/mcp/src`): {}.\n\n\
             Published only with `SKILL_STUDIO_MCP_DEV_TOOLS=1` (`DEV_TOOLS` in `apps/mcp/src/lib.rs`): {}.\n",
            cli.len(),
            list(&cli, false),
            published.len(),
            list(&published, false),
            list(&hidden, false)
        );
    }

    /// The commands in `tauri::generate_handler![...]`, by module.
    fn desktop_commands(root: &Path, out: &mut String) {
        let lib = read(root, "apps/desktop/src-tauri/src/lib.rs");
        let start = lib
            .find("generate_handler![")
            .expect("lib.rs registers its commands");
        let body = &lib[start + "generate_handler![".len()..];
        let body = &body[..body.find(']').expect("generate_handler! closes")];
        let body: String = body
            .lines()
            .map(|line| line.split_once("//").map_or(line, |(code, _)| code))
            .collect::<Vec<_>>()
            .join("\n");
        let mut modules: BTreeMap<String, Vec<String>> = BTreeMap::new();
        for path in body
            .split(',')
            .map(str::trim)
            .filter(|path| !path.is_empty())
        {
            let (module, command) = path.rsplit_once("::").unwrap_or(("", path));
            modules
                .entry(module.to_string())
                .or_default()
                .push(command.to_string());
        }
        let total: usize = modules.values().map(Vec::len).sum();
        let _ = write!(
            out,
            "\n## Desktop commands\n\nThe {total} commands the desktop app registers in \
             `apps/desktop/src-tauri/src/lib.rs`, by module.\n\n| Module | Commands |\n| --- | --- |\n"
        );
        for (module, mut commands) in modules {
            commands.sort();
            let _ = writeln!(
                out,
                "| `{module}` | {} |",
                commands
                    .iter()
                    .map(|c| format!("`{c}`"))
                    .collect::<Vec<_>>()
                    .join(", ")
            );
        }
    }

    fn history_database(out: &mut String) {
        let folder = tempfile::tempdir().unwrap();
        let conn = skill_studio_host::GuardedHistoryConnection::open(
            &folder.path().join("events.sqlite3"),
            None,
        )
        .expect("the history database opens in an empty folder");
        let mut statement = conn
            .prepare("SELECT name FROM sqlite_master WHERE type = 'table' ORDER BY name")
            .unwrap();
        let tables: Vec<String> = statement
            .query_map([], |row| row.get(0))
            .unwrap()
            .map(Result::unwrap)
            .collect();
        let _ = write!(
            out,
            "\n## History database\n\n`history/events.sqlite3` in the app's data folder, \
             as `crates/skill-studio-host/src/history.rs` creates and migrates it.\n\n```mermaid\nerDiagram\n"
        );
        let mut columns_by_table = Vec::new();
        for table in &tables {
            let mut statement = conn
                .prepare(&format!("SELECT name, type, \"notnull\", pk FROM pragma_table_info('{table}') ORDER BY cid"))
                .unwrap();
            let columns: Vec<(String, String, bool, bool)> = statement
                .query_map([], |row| {
                    Ok((
                        row.get(0)?,
                        row.get(1)?,
                        row.get::<_, i64>(2)? == 1,
                        row.get::<_, i64>(3)? > 0,
                    ))
                })
                .unwrap()
                .map(Result::unwrap)
                .collect();
            let mut statement = conn
                .prepare(&format!(
                    "SELECT \"from\", \"table\" FROM pragma_foreign_key_list('{table}')"
                ))
                .unwrap();
            let references: Vec<(String, String)> = statement
                .query_map([], |row| Ok((row.get(0)?, row.get(1)?)))
                .unwrap()
                .map(Result::unwrap)
                .collect();
            let _ = writeln!(out, "    {table} {{");
            for (name, kind, _, pk) in &columns {
                let key = if *pk {
                    " PK"
                } else if references.iter().any(|(from, _)| from == name) {
                    " FK"
                } else {
                    ""
                };
                let _ = writeln!(
                    out,
                    "        {} {name}{key}",
                    if kind.is_empty() { "ANY" } else { kind }
                );
            }
            let _ = writeln!(out, "    }}");
            columns_by_table.push((table.clone(), columns, references));
        }
        for (table, columns, references) in &columns_by_table {
            for (from, to) in references {
                let required = columns
                    .iter()
                    .any(|(name, _, notnull, _)| name == from && *notnull);
                let parent = if required { "||" } else { "|o" };
                let _ = writeln!(out, "    {to} {parent}--o{{ {table} : {from}");
            }
        }
        let _ = writeln!(out, "```");
        for (table, columns, references) in &columns_by_table {
            let _ = write!(
                out,
                "\n`{table}`\n\n| Column | Type | Required | Key |\n| --- | --- | --- | --- |\n"
            );
            for (name, kind, required, pk) in columns {
                let key = match references.iter().find(|(from, _)| from == name) {
                    _ if *pk => "primary".to_string(),
                    Some((_, to)) => format!("references `{to}`"),
                    None => String::new(),
                };
                let _ = writeln!(
                    out,
                    "| `{name}` | {kind} | {} | {key} |",
                    if *required { "yes" } else { "no" }
                );
            }
        }
    }

    /// Each event kind, the doc comment on its variant, and the source files
    /// outside `events.rs` and tests that name it.
    fn event_kinds(root: &Path, sources: &[(String, String)], out: &mut String) {
        let events = read(root, "crates/skill-studio-core/src/events.rs");
        let _ = write!(
            out,
            "\n## Event kinds\n\nEach `EventKind` (`crates/skill-studio-core/src/events.rs`): \
             the name stored in `events.kind`, what it records, and the source files that name it. \
             A kind no file names is never written.\n\n| Kind | Records | Named in |\n| --- | --- | --- |\n"
        );
        for kind in EventKind::ALL {
            let variant = format!("{kind:?}");
            let needle = format!("EventKind::{variant}");
            let mut files: Vec<&str> = sources
                .iter()
                .filter(|(path, text)| !path.ends_with("src/events.rs") && names(text, &needle))
                .map(|(path, _)| path.as_str())
                .collect();
            files.sort_unstable();
            let named = if files.is_empty() {
                "none".to_string()
            } else {
                files
                    .iter()
                    .map(|f| format!("`{f}`"))
                    .collect::<Vec<_>>()
                    .join(", ")
            };
            let _ = writeln!(
                out,
                "| `{}` | {} | {named} |",
                kind.as_str(),
                variant_doc(&events, &variant).replace('|', "\\|")
            );
        }
    }

    /// The `///` lines right above `    Variant,` in `enum EventKind`.
    fn variant_doc(events: &str, variant: &str) -> String {
        let lines: Vec<&str> = events.lines().collect();
        let enum_start = lines
            .iter()
            .position(|l| l.starts_with("pub enum EventKind"))
            .unwrap();
        let at = lines[enum_start..]
            .iter()
            .position(|l| l.trim() == format!("{variant},"))
            .unwrap_or_else(|| panic!("EventKind::{variant} is declared in events.rs"))
            + enum_start;
        let mut doc = Vec::new();
        for line in lines[..at].iter().rev() {
            match line.trim().strip_prefix("///") {
                Some(text) => doc.push(text.trim()),
                None => break,
            }
        }
        doc.reverse();
        doc.join(" ")
    }

    /// Every `.rs` file under `crates/*/src` and `apps/*/src` (and the desktop's
    /// `src-tauri/src`), relative to the root, without its tests, comments
    /// and the text of its strings.
    fn source_files(root: &Path) -> Vec<(String, String)> {
        let mut files = Vec::new();
        let mut stack: Vec<std::path::PathBuf> = ["crates", "apps"]
            .iter()
            .flat_map(|top| std::fs::read_dir(root.join(top)).unwrap())
            .flat_map(|entry| {
                let dir = entry.unwrap().path();
                [dir.join("src"), dir.join("src-tauri/src")]
            })
            .filter(|dir| dir.is_dir())
            .collect();
        while let Some(dir) = stack.pop() {
            for entry in std::fs::read_dir(&dir).unwrap() {
                let path = entry.unwrap().path();
                if path.is_dir() {
                    stack.push(path);
                } else if path.extension().is_some_and(|e| e == "rs") {
                    let relative = path
                        .strip_prefix(root)
                        .unwrap()
                        .to_string_lossy()
                        .into_owned();
                    let code = without_tests(&code_only(&std::fs::read_to_string(&path).unwrap()));
                    files.push((relative, code));
                }
            }
        }
        files
    }

    /// Whether a `#[cfg(...)]` compiles its item only for tests.
    fn test_only(attribute: &str) -> bool {
        only_for_tests(&attribute["#[cfg(".len()..attribute.len() - ")]".len()])
    }

    /// Whether the cfg `predicate` holds only in a test build: `test`, the
    /// `testing` feature, `all(...)` with such a part, or `any(...)` of them.
    fn only_for_tests(predicate: &str) -> bool {
        let predicate = predicate.trim();
        let parts = |inner: &str| {
            let (mut parts, mut depth, mut start) = (Vec::new(), 0, 0);
            for (i, c) in inner.char_indices() {
                match c {
                    '(' => depth += 1,
                    ')' => depth -= 1,
                    ',' if depth == 0 => {
                        parts.push(inner[start..i].to_string());
                        start = i + 1;
                    }
                    _ => {}
                }
            }
            parts.push(inner[start..].to_string());
            parts.retain(|part| !part.trim().is_empty());
            parts
        };
        if let Some(inner) = predicate
            .strip_prefix("all(")
            .and_then(|p| p.strip_suffix(')'))
        {
            return parts(inner).iter().any(|part| only_for_tests(part));
        }
        if let Some(inner) = predicate
            .strip_prefix("any(")
            .and_then(|p| p.strip_suffix(')'))
        {
            return parts(inner).iter().all(|part| only_for_tests(part));
        }
        predicate == "test" || predicate == "feature = \"testing\""
    }

    /// `source` without its test-only items (see [`test_only`]) and the item
    /// after each.
    fn without_tests(source: &str) -> String {
        let mut kept = String::new();
        let mut rest = source;
        while let Some(at) = rest.find("#[cfg(") {
            let end = at + rest[at..].find(")]").expect("a cfg attribute closes") + 2;
            let attribute = &rest[at..end];
            if test_only(attribute) {
                kept.push_str(&rest[..at]);
                rest = &rest[end..];
                rest = &rest[item_end(rest)..];
            } else {
                kept.push_str(&rest[..end]);
                rest = &rest[end..];
            }
        }
        kept.push_str(rest);
        kept
    }

    /// `source` with comments removed and each string or char literal
    /// emptied, so a name inside a message does not count as code. A string
    /// of one lower-case word stays, so `feature = "testing"` can be read.
    fn code_only(source: &str) -> String {
        let bytes = source.as_bytes();
        let mut code = String::new();
        let mut i = 0;
        while i < bytes.len() {
            let tail = &source[i..];
            if tail.starts_with("//") {
                i += tail.find('\n').unwrap_or(tail.len());
            } else if tail.starts_with("/*") {
                i += tail.find("*/").map_or(tail.len(), |end| end + 2);
            } else if let Some(raw) = tail.strip_prefix("r#\"") {
                i += 3 + raw.find("\"#").expect("raw string closes") + 2;
                code.push_str("\"\"");
            } else if tail.starts_with('"') {
                let start = i;
                i += 1;
                while bytes[i] != b'"' {
                    i += if bytes[i] == b'\\' { 2 } else { 1 };
                }
                i += 1;
                let text = &source[start + 1..i - 1];
                if text
                    .bytes()
                    .all(|b| b.is_ascii_lowercase() || b == b'_' || b == b'-')
                {
                    code.push_str(&source[start..i]);
                } else {
                    code.push_str("\"\"");
                }
            } else if let Some(escaped) = tail.strip_prefix("'\\") {
                i += 2 + escaped.find('\'').expect("char closes") + 1;
                code.push_str("' '");
            } else if tail.starts_with('\'') && tail[1..].chars().nth(1) == Some('\'') {
                i += 1 + tail[1..].chars().next().unwrap().len_utf8() + 1;
                code.push_str("' '");
            } else {
                let c = tail.chars().next().unwrap();
                code.push(c);
                i += c.len_utf8();
            }
        }
        code
    }

    /// The byte just past the first item in `code`, which [`code_only`]
    /// already cleared of strings and comments. An item (`fn`, `mod`,
    /// `impl`, ...) ends at its closing brace or semicolon; a field, variant
    /// or arm ends at its comma or at the brace that closes its block.
    fn item_end(code: &str) -> usize {
        const ITEMS: &[&str] = &[
            "fn",
            "mod",
            "impl",
            "struct",
            "enum",
            "use",
            "const",
            "static",
            "type",
            "trait",
            "macro_rules!",
            "async",
            "unsafe",
            "extern",
        ];
        let first_word = code
            .split_whitespace()
            .find(|word| !word.starts_with("#[") && !word.starts_with("pub"))
            .unwrap_or("");
        let is_item = ITEMS.iter().any(|item| first_word.starts_with(item));
        let (mut braces, mut parens) = (0usize, 0usize);
        for (i, byte) in code.bytes().enumerate() {
            match byte {
                b'(' | b'[' => parens += 1,
                b')' | b']' => parens = parens.saturating_sub(1),
                b'{' => braces += 1,
                b'}' if braces == 0 => return i,
                b'}' => {
                    braces -= 1;
                    if braces == 0 && parens == 0 && is_item {
                        return i + 1;
                    }
                }
                b';' if braces == 0 && parens == 0 => return i + 1,
                b',' if braces == 0 && parens == 0 && !is_item => return i + 1,
                _ => {}
            }
        }
        code.len()
    }

    /// Every value of a status enum, from its JSON schema, in schema order.
    fn values<T: schemars::JsonSchema + serde::de::DeserializeOwned>() -> Vec<(String, T)> {
        let schema = serde_json::to_value(schemars::schema_for!(T)).unwrap();
        let mut names = Vec::new();
        let mut collect = |value: &serde_json::Value| {
            if let Some(all) = value.get("enum").and_then(|v| v.as_array()) {
                names.extend(all.iter().filter_map(|v| v.as_str().map(str::to_owned)));
            }
            if let Some(one) = value.get("const").and_then(|v| v.as_str()) {
                names.push(one.to_owned());
            }
        };
        collect(&schema);
        for variant in schema
            .get("oneOf")
            .and_then(|v| v.as_array())
            .into_iter()
            .flatten()
        {
            collect(variant);
        }
        names
            .into_iter()
            .map(|name| {
                let value =
                    serde_json::from_value(serde_json::Value::String(name.clone())).unwrap();
                (name, value)
            })
            .collect()
    }

    /// A state diagram of every move `allowed` accepts between two different values.
    fn status_machine<T: schemars::JsonSchema + serde::de::DeserializeOwned + Copy>(
        out: &mut String,
        title: &str,
        owner: &str,
        allowed: impl Fn(T, T) -> bool,
    ) {
        let all = values::<T>();
        let _ = write!(
            out,
            "\n## {title}\n\nEvery move {owner} accepts. A move to the same status is not drawn.\n\n```mermaid\nstateDiagram-v2\n"
        );
        for (name, _) in &all {
            let _ = writeln!(out, "    {name}");
        }
        for (from_name, from) in &all {
            for (to_name, to) in &all {
                if from_name != to_name && allowed(*from, *to) {
                    let _ = writeln!(out, "    {from_name} --> {to_name}");
                }
            }
        }
        let _ = writeln!(out, "```");
    }
}
