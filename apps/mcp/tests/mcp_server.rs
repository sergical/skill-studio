// Integration test binaries aren't covered by the lib crate's
// `cfg_attr(test, allow(...))`: this file compiles as its own crate, so
// the same allow needs to be declared here too.
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

//! End-to-end tests: spawns the built `skill-studio-mcp` binary as a real
//! child process over stdio (the same transport a real MCP client uses) and
//! calls tools through `rmcp`'s client. Covers the PR 6 acceptance list:
//! restart equivalence, statelessness within one process, error mapping,
//! progress notifications, and that scope resolution follows the process's
//! environment variables rather than the real machine.

use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::Arc;

use rmcp::model::{CallToolRequestParams, ProgressNotificationParam, ProgressToken};
use rmcp::service::{NotificationContext, RunningService};
use rmcp::transport::TokioChildProcess;
use rmcp::{ClientHandler, RoleClient, ServiceExt};
use skill_studio_core::testing::fixtures;

#[path = "../../cli/tests/support/test_home.rs"]
mod test_home;

fn complete_folder_tree(root: &Path) -> Vec<(PathBuf, u64, Vec<u8>)> {
    fn walk(root: &Path, path: &Path, entries: &mut Vec<(PathBuf, u64, Vec<u8>)>) {
        let metadata = std::fs::symlink_metadata(path).unwrap();
        let bytes = if metadata.is_symlink() {
            std::fs::read_link(path)
                .unwrap()
                .as_os_str()
                .as_encoded_bytes()
                .to_vec()
        } else if metadata.is_file() {
            std::fs::read(path).unwrap()
        } else {
            Vec::new()
        };
        entries.push((
            path.strip_prefix(root).unwrap().to_path_buf(),
            metadata.len(),
            bytes,
        ));
        if metadata.is_dir() {
            for entry in std::fs::read_dir(path).unwrap() {
                walk(root, &entry.unwrap().path(), entries);
            }
        }
    }
    let mut entries = Vec::new();
    walk(root, root, &mut entries);
    entries.sort();
    entries
}

fn mcp_bin() -> PathBuf {
    std::env::var_os("SKILL_STUDIO_TEST_MCP_BINARY").map_or_else(
        || env!("CARGO_BIN_EXE_skill-studio-mcp").into(),
        PathBuf::from,
    )
}

/// Materializes a named fixture (see `skill_studio_core::testing::fixtures`)
/// to a fresh temp directory and returns its canonical path.
fn materialized_fixture(name: &str) -> PathBuf {
    let dir = tempfile::tempdir().unwrap().keep();
    let (_, builder) = fixtures::all()
        .into_iter()
        .find(|(n, _)| *n == name)
        .unwrap();
    builder
        .materialize(&dir)
        .unwrap_or_else(|e| panic!("materialize {name}: {e}"));
    dir.canonicalize().unwrap()
}

/// Counts progress notifications received on a client connection, so tests
/// can assert "at least one" or "none" without threading a channel through.
#[derive(Clone, Default)]
struct CountingClient {
    home: Arc<test_home::TestHome>,
    count: Arc<AtomicUsize>,
}

impl ClientHandler for CountingClient {
    async fn on_progress(
        &self,
        _params: ProgressNotificationParam,
        _context: NotificationContext<RoleClient>,
    ) {
        self.count.fetch_add(1, Ordering::SeqCst);
    }
}

/// Spawns `skill-studio-mcp` with the given environment and connects a
/// client to it over stdio, exactly as a real MCP client would.
async fn connect(
    env: &[(&str, &str)],
) -> (RunningService<RoleClient, CountingClient>, CountingClient) {
    let client = CountingClient::default();
    let mut command = client.home.command(mcp_bin());
    command.stderr(Stdio::null());
    if let Some((_, home)) = env.iter().find(|(key, home)| {
        matches!(*key, "SKILL_STUDIO_HOME" | "SKILL_STUDIO_FIXTURE") && Path::new(home).exists()
    }) {
        test_home::assert_temporary_home(Path::new(home));
        command.env("HOME", home);
    }
    for (key, value) in env {
        if *key == "HOME" {
            test_home::assert_temporary_home(Path::new(value));
        }
        command.env(key, value);
    }
    let transport = TokioChildProcess::new(tokio::process::Command::from(command))
        .expect("spawn skill-studio-mcp");
    let running = client
        .clone()
        .serve(transport)
        .await
        .expect("initialize skill-studio-mcp");
    (running, client)
}

fn scan_args() -> serde_json::Map<String, serde_json::Value> {
    serde_json::json!({"skills": [], "timings": false})
        .as_object()
        .unwrap()
        .clone()
}

async fn call_scan(
    client: &RunningService<RoleClient, CountingClient>,
    progress_token: Option<i64>,
) -> serde_json::Value {
    let mut params = CallToolRequestParams::new("scan").with_arguments(scan_args());
    if let Some(token) = progress_token {
        params.meta = Some(rmcp::model::RequestMetaObject::with_progress_token(
            ProgressToken(rmcp::model::NumberOrString::Number(token)),
        ));
    }
    let result = client
        .call_tool(params)
        .await
        .expect("call_tool(scan) should reach the tool, not error at the transport layer");
    result
        .structured_content
        .expect("scan's CallToolResult always carries structured_content (the envelope)")
}

/// Lists every file under `dir`, relative to it, sorted; `None` when `dir`
/// doesn't exist.
fn snapshot_tree(dir: &Path) -> Option<Vec<PathBuf>> {
    if !dir.exists() {
        return None;
    }
    fn walk(dir: &Path, root: &Path, out: &mut Vec<PathBuf>) {
        for entry in std::fs::read_dir(dir).unwrap() {
            let entry = entry.unwrap();
            let path = entry.path();
            if path.is_dir() {
                walk(&path, root, out);
            } else {
                out.push(path.strip_prefix(root).unwrap().to_path_buf());
            }
        }
    }
    let mut out = Vec::new();
    walk(dir, dir, &mut out);
    out.sort();
    Some(out)
}

/// The same hazard the CLI's `--home` flag has: `SKILL_STUDIO_HOME` must
/// derive its own history root from itself, never from the real machine's
/// ambient XDG data root. Scope resolution follows the scope (the
/// environment the server was started with), never the process.
///
/// The server's `HOME` is a private empty directory and `XDG_DATA_HOME` is
/// cleared, so its ambient data root sits where only this run can write.
/// The real `~/.local/share/skill-studio` also takes writes from the
/// desktop app and other test runs, which a before/after snapshot of it
/// cannot tell apart from a leak.
#[tokio::test]
async fn skill_studio_home_env_var_never_touches_the_real_data_root() {
    let ambient_home = tempfile::tempdir().unwrap();
    let ambient_home = ambient_home.path().canonicalize().unwrap();

    let home = tempfile::tempdir().unwrap().keep();
    let dir = home.join(".agents/skills/zeta-bad");
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::write(
        dir.join("SKILL.md"),
        b"---\nname: zeta-bad\ndescription: Use this: when needed\n---\nBody.\n",
    )
    .unwrap();
    std::fs::write(
        home.join(".agents/.skill-lock.json"),
        br#"{"version":3,"skills":{"zeta-bad":{"source":"owner/zeta-bad","sourceType":"github","sourceUrl":"https://github.com/owner/zeta-bad","skillFolderHash":"deadbeef","installedAt":"2026-01-01T00:00:00Z","updatedAt":"2026-01-01T00:00:00Z"}}}"#,
    )
    .unwrap();
    let home = home.canonicalize().unwrap();

    let env = [
        ("SKILL_STUDIO_HOME", home.to_str().unwrap()),
        ("HOME", ambient_home.to_str().unwrap()),
        ("XDG_DATA_HOME", ""),
    ];
    let (client, _) = connect(&env).await;
    let scan = call_scan(&client, None).await;
    let history_root = scan["scope"]["history_root"].as_str().unwrap();
    client.cancel().await.ok();

    assert!(
        Path::new(history_root).starts_with(&home),
        "history_root {history_root} is not under {}",
        home.display()
    );

    assert_eq!(
        snapshot_tree(&ambient_home),
        Some(Vec::new()),
        "an env-scoped run wrote under the ambient home {}",
        ambient_home.display()
    );
    std::fs::remove_dir_all(&home).ok();
}

/// A live home (not a fixture: these tools write) with one universal
/// `gamma` skill linked from Claude Code, one `manual-only` skill no
/// install ledger claims, and a `.skill-lock.json` naming `gamma` as
/// skills.sh-owned. Matches `apps/cli/tests/envelope.rs::parkable_live_home`
/// so the two surfaces are driven over the same shape.
/// The `TempDir` comes back with the path: hold it for the test's
/// lifetime and the tree goes away even when an assertion panics.
fn live_home() -> (tempfile::TempDir, PathBuf) {
    // Canonical from the start: on macOS a temp dir is reached
    // through the `/var` -> `/private/var` symlink, and a link
    // written under the uncanonical path lies outside the scope the
    // runtime roots at the canonical one.
    let dir = tempfile::tempdir().unwrap();
    let home = dir.path().canonicalize().unwrap();
    let gamma_dir = home.join(".agents/skills/gamma");
    std::fs::create_dir_all(&gamma_dir).unwrap();
    std::fs::write(
        gamma_dir.join("SKILL.md"),
        b"---\nname: gamma\ndescription: A parkable skill.\n---\nBody.\n",
    )
    .unwrap();
    let claude_skills = home.join(".claude/skills");
    std::fs::create_dir_all(&claude_skills).unwrap();
    #[cfg(unix)]
    std::os::unix::fs::symlink(&gamma_dir, claude_skills.join("gamma")).unwrap();

    let manual_dir = claude_skills.join("manual-only");
    std::fs::create_dir_all(&manual_dir).unwrap();
    std::fs::write(
        manual_dir.join("SKILL.md"),
        b"---\nname: manual-only\ndescription: A hand-written skill.\n---\nBody.\n",
    )
    .unwrap();

    std::fs::write(
        home.join(".agents/.skill-lock.json"),
        serde_json::to_vec(&serde_json::json!({
            "version": 3,
            "skills": {
                "gamma": {
                    "source": "owner/gamma",
                    "sourceType": "github",
                    "sourceUrl": "https://github.com/owner/gamma",
                    "skillFolderHash": "deadbeef",
                    "installedAt": "2024-01-01T00:00:00Z",
                    "updatedAt": "2024-01-01T00:00:00Z",
                }
            }
        }))
        .unwrap(),
    )
    .unwrap();

    (dir, home)
}

fn record_claude_skill_use(home: &Path, skill: &str) {
    let transcripts = home.join(".claude/projects/-work");
    std::fs::create_dir_all(&transcripts).unwrap();
    let yesterday = (chrono::Utc::now() - chrono::Duration::days(1)).to_rfc3339();
    std::fs::write(
        transcripts.join("session.jsonl"),
        format!(
            "{}\n",
            serde_json::json!({"type":"assistant","sessionId":"s1","timestamp":yesterday,"cwd":"/work",
                "message":{"content":[{"type":"tool_use","name":"Skill","input":{"skill":skill}}]}})
        ),
    )
    .unwrap();
}

/// Calls one tool by name and returns its envelope, the way `call_scan`
/// does for `scan`.
async fn call_tool(
    client: &RunningService<RoleClient, CountingClient>,
    tool: &str,
    arguments: serde_json::Value,
) -> serde_json::Value {
    let params = CallToolRequestParams::new(tool.to_owned())
        .with_arguments(arguments.as_object().unwrap().clone());
    let result = client.call_tool(params).await.unwrap_or_else(|e| {
        panic!("call_tool({tool}) should reach the tool, not error at the transport layer: {e}")
    });
    result.structured_content.unwrap_or_else(|| {
        panic!("{tool}'s CallToolResult always carries structured_content (the envelope)")
    })
}

/// The schema 2 answer of a write with its undo handle replaced by the
/// number of changes it names, so an answer compares exactly.
async fn write_answer(
    client: &RunningService<RoleClient, CountingClient>,
    tool: &'static str,
    arguments: serde_json::Value,
) -> (serde_json::Value, Option<String>) {
    let result = call_tool_result(client, tool, arguments).await;
    let mut answer = schema_2_answer(&result);
    assert_fields_published(client, tool, &answer).await;
    let handle = answer
        .get("undo")
        .and_then(serde_json::Value::as_str)
        .map(str::to_owned);
    if handle.is_some() {
        answer["undo"] = "<undo>".into();
    }
    if let Some(error) = answer.get_mut("error") {
        error.as_object_mut().unwrap().remove("correlation_id");
    }
    (answer, handle)
}

/// Each write tool publishes only the fields it answers; this checks that
/// every field in `answer`, and in its `changed` rows, is one of them.
async fn assert_fields_published(
    client: &RunningService<RoleClient, CountingClient>,
    tool: &str,
    answer: &serde_json::Value,
) {
    let tools = client.list_all_tools().await.unwrap();
    let schema = tools.iter().find(|t| t.name == tool).unwrap();
    let schema = serde_json::Value::Object((**schema.output_schema.as_ref().unwrap()).clone());
    let fields = |object: &serde_json::Value, properties: &serde_json::Value| {
        for name in object.as_object().unwrap().keys() {
            assert!(
                properties.get(name).is_some(),
                "{tool} answers `{name}`, which its outputSchema does not name"
            );
        }
    };
    fields(answer, &schema["properties"]);
    for row in answer["changed"].as_array().into_iter().flatten() {
        fields(row, &schema["properties"]["changed"]["items"]["properties"]);
    }
}

/// Flow: an agent tidies up with the schema 2 writes: parks two unused
/// skills in one call, repeats it, undoes the whole call with its one
/// handle, repeats the undo, parks one skill again and retries the old
/// handle, redoes with the undo's own handle, parks a copy by its ref, turns
/// it back on and undoes that, and undoes a review date through the handle
/// `history` shows. Then the refusals: a schema 1 `deployment_id`, a skill
/// that is not parked, a handle that is not one.
/// Expectation: each answer is exactly the one below (B39), and the files
/// match: the shared folder and the Claude Code link go and come back.
/// A failure means an agent cannot undo what it just did in one call, or
/// misreads what a write changed.
#[tokio::test]
async fn schema_2_park_unpark_and_undo_answer_exactly_and_reverse_the_whole_call() {
    let (_home_dir, home) = live_home();
    let (client, _) = connect(&[("SKILL_STUDIO_HOME", home.to_str().unwrap())]).await;
    let shared = home.join(".agents/skills/gamma/SKILL.md");
    let link = home.join(".claude/skills/gamma");
    let own = home.join(".claude/skills/manual-only/SKILL.md");
    let untrusted_rows = serde_json::json!(["changed[].skill", "changed[].from", "changed[].to"]);

    let (parked, handle) = write_answer(
        &client,
        "park",
        serde_json::json!({"skills": ["gamma", "manual-only"]}),
    )
    .await;
    assert_eq!(
        parked,
        serde_json::json!({
            "untrusted": untrusted_rows,
            "changed": [
                {"skill": "gamma", "from": "global", "to": "parked"},
                {"skill": "manual-only", "from": "global/claude-code", "to": "parked/claude-code"},
            ],
            "undo": "<undo>",
        })
    );
    assert!(!shared.exists() && link.symlink_metadata().is_err() && !own.exists());

    let (again, none) =
        write_answer(&client, "park", serde_json::json!({"skills": ["gamma"]})).await;
    assert_eq!(
        again,
        serde_json::json!({
            "untrusted": ["unchanged[].skill"],
            "changed": [],
            "unchanged": [{"skill": "gamma", "why": "already parked"}],
        })
    );
    assert_eq!(none, None);

    let handle = handle.unwrap();
    let (undone, redo) = write_answer(&client, "undo", serde_json::json!({"handle": handle})).await;
    assert_eq!(
        undone,
        serde_json::json!({
            "untrusted": ["changed[].skill", "changed[].from", "changed[].to", "changed[].undid"],
            "changed": [
                {"skill": "manual-only", "from": "parked/claude-code", "to": "global/claude-code", "undid": "park"},
                {"skill": "gamma", "from": "parked", "to": "global", "undid": "park"},
            ],
            "open_sessions": {"state": "updated"},
            "undo": "<undo>",
        })
    );
    assert!(shared.is_file() && link.symlink_metadata().is_ok() && own.is_file());

    let (repeat, _) = write_answer(&client, "undo", serde_json::json!({"handle": handle})).await;
    assert_eq!(
        repeat,
        serde_json::json!({
            "untrusted": ["unchanged[].skill"],
            "changed": [],
            "unchanged": [
                {"skill": "manual-only", "why": "already undone"},
                {"skill": "gamma", "why": "already undone"},
            ],
        })
    );

    // The old handle leaves alone a copy that a newer park put in the
    // same place, and the redo handle parks again only what it can.
    let (_, later) = write_answer(&client, "park", serde_json::json!({"skills": ["gamma"]})).await;
    let (stale, _) = write_answer(&client, "undo", serde_json::json!({"handle": handle})).await;
    assert_eq!(stale["changed"], serde_json::json!([]), "{stale}");
    assert!(!shared.exists() && own.is_file());
    let (redone, again) = write_answer(
        &client,
        "undo",
        serde_json::json!({"handle": redo.unwrap()}),
    )
    .await;
    assert_eq!(
        redone,
        serde_json::json!({
            "untrusted": ["changed[].skill", "changed[].from", "changed[].to", "changed[].undid", "unchanged[].skill"],
            "changed": [
                {"skill": "manual-only", "from": "global/claude-code", "to": "parked/claude-code", "undid": "unpark"},
            ],
            "unchanged": [{"skill": "gamma", "why": "already undone"}],
            "open_sessions": {"state": "updated"},
            "undo": "<undo>",
        })
    );
    assert!(!own.exists());
    for handle in [again, later] {
        let (back, _) = write_answer(
            &client,
            "undo",
            serde_json::json!({"handle": handle.unwrap()}),
        )
        .await;
        assert_eq!(back["changed"].as_array().unwrap().len(), 1, "{back}");
    }
    assert!(shared.is_file() && own.is_file());

    let gamma = schema_2_answer(
        &call_tool_result(&client, "skill", serde_json::json!({"name": "gamma"})).await,
    );
    let shared_ref = gamma["copies"]
        .as_array()
        .unwrap()
        .iter()
        .find(|copy| copy["where"] == "global")
        .unwrap()["ref"]
        .clone();
    let (by_ref, _) =
        write_answer(&client, "park", serde_json::json!({"skills": [shared_ref]})).await;
    assert_eq!(
        by_ref["changed"],
        serde_json::json!([{"skill": "gamma", "from": "global", "to": "parked"}])
    );
    let (on, turn_on) =
        write_answer(&client, "unpark", serde_json::json!({"skills": ["gamma"]})).await;
    assert_eq!(
        on,
        serde_json::json!({
            "untrusted": untrusted_rows,
            "changed": [{"skill": "gamma", "from": "parked", "to": "global"}],
            "undo": "<undo>",
        })
    );
    let (off, _) = write_answer(
        &client,
        "undo",
        serde_json::json!({"handle": turn_on.unwrap()}),
    )
    .await;
    assert_eq!(
        off["changed"],
        serde_json::json!([{"skill": "gamma", "from": "global", "to": "parked", "undid": "unpark"}])
    );
    assert!(!shared.exists());

    let review = call_tool(
        &client,
        "review_set",
        serde_json::json!({"skill": "manual-only", "date": "2027-01-01"}),
    )
    .await;
    let history = schema_2_answer(
        &call_tool_result(
            &client,
            "history",
            serde_json::json!({"skill": "manual-only"}),
        )
        .await,
    );
    assert_eq!(
        history["changes"][0]["undo"], review["event_id"],
        "{history}"
    );
    let (cleared, _) = write_answer(
        &client,
        "undo",
        serde_json::json!({"handle": history["changes"][0]["undo"]}),
    )
    .await;
    assert_eq!(
        cleared["changed"],
        serde_json::json!([{"skill": "manual-only", "where": "global", "undid": "review_date_change"}])
    );
    let after = schema_2_answer(
        &call_tool_result(&client, "skill", serde_json::json!({"name": "manual-only"})).await,
    );
    assert!(after.get("review_date").is_none(), "{after}");

    let (schema_1, _) = write_answer(
        &client,
        "park",
        serde_json::json!({"deployment_id": "dep:v1/x"}),
    )
    .await;
    assert_eq!(
        schema_1,
        serde_json::json!({
            "untrusted": ["error.message", "error.fix.args"],
            "error": {
                "code": "invalid_request",
                "message": "park does not take `deployment_id`. It takes `skills`, `detail`, `dry_run`.",
                "fix": {"tool": "park", "args": {"skills": ["dep:v1/x"]}},
            },
        })
    );
    let (not_parked, _) = write_answer(
        &client,
        "unpark",
        serde_json::json!({"skills": ["manual-only"]}),
    )
    .await;
    assert_eq!(
        not_parked,
        serde_json::json!({
            "untrusted": ["error.message"],
            "error": {
                "code": "unsupported",
                "message": "No copy of manual-only can be changed. Park needs an installed folder and unpark needs a parked copy.",
            },
        })
    );
    let (not_a_handle, _) =
        write_answer(&client, "undo", serde_json::json!({"handle": "gamma"})).await;
    assert_eq!(
        not_a_handle["error"]["code"], "invalid_request",
        "{not_a_handle}"
    );
    client.cancel().await.ok();
}

/// Flow: an agent fixes a skill whose SKILL.md header does not parse,
/// splits a shared skill so every agent that reads it has its own copy, and
/// sets and clears a review date, repeating and undoing each call.
/// Expectation: each answer is exactly the one below (B39), and the files
/// match: the header is repaired and back, the shared folder is replaced by
/// one copy per agent and back.
/// A failure means an agent cannot repair or split a skill in one call, or
/// cannot undo it with the handle the answer gives.
#[tokio::test]
async fn schema_2_fix_split_and_set_review_answer_exactly_and_undo() {
    let (_home_dir, home) = live_home();
    let broken = home.join(".agents/skills/broken/SKILL.md");
    let malformed = "---\nname: broken\ndescription: Use this: when broken\n---\nBody\n";
    std::fs::create_dir_all(broken.parent().unwrap()).unwrap();
    std::fs::write(&broken, malformed).unwrap();
    let (client, _) = connect(&[("SKILL_STUDIO_HOME", home.to_str().unwrap())]).await;
    let undo = |handle: Option<String>| serde_json::json!({"handle": handle.unwrap()});

    let (fixed, handle) =
        write_answer(&client, "fix", serde_json::json!({"skills": ["broken"]})).await;
    assert_eq!(
        fixed,
        serde_json::json!({
            "untrusted": ["changed[].skill", "changed[].where"],
            "changed": [{"skill": "broken", "where": "global", "fixed": "SKILL.md header"}],
            "undo": "<undo>",
        })
    );
    assert!(!std::fs::read_to_string(&broken)
        .unwrap()
        .contains("description: Use this:"));
    let (again, _) = write_answer(&client, "fix", serde_json::json!({"skills": ["broken"]})).await;
    assert_eq!(
        again["unchanged"],
        serde_json::json!([{"skill": "broken", "why": "nothing to fix"}])
    );
    let (undone, _) = write_answer(&client, "undo", undo(handle)).await;
    assert_eq!(
        undone["changed"],
        serde_json::json!([{"skill": "broken", "where": "global", "undid": "repair_skill_frontmatter"}])
    );
    assert_eq!(std::fs::read_to_string(&broken).unwrap(), malformed);

    // A copy's ref fixes that copy only.
    let codex_broken = home.join(".codex/skills/broken/SKILL.md");
    std::fs::create_dir_all(codex_broken.parent().unwrap()).unwrap();
    std::fs::write(&codex_broken, malformed).unwrap();
    let copies = schema_2_answer(
        &call_tool_result(&client, "skill", serde_json::json!({"name": "broken"})).await,
    );
    let global_ref = copies["copies"]
        .as_array()
        .unwrap()
        .iter()
        .find(|copy| copy["where"] == "global")
        .unwrap()["ref"]
        .clone();
    let (by_ref, _) =
        write_answer(&client, "fix", serde_json::json!({"skills": [global_ref]})).await;
    assert_eq!(
        by_ref["changed"],
        serde_json::json!([{"skill": "broken", "where": "global", "fixed": "SKILL.md header"}])
    );
    assert_eq!(std::fs::read_to_string(&codex_broken).unwrap(), malformed);

    // `all` takes what `skills` calls Broken or Warning: it fixes the other
    // copy, and names each skill it cannot fix and why.
    for name in ["blank-a", "blank-b"] {
        let folder = home.join(".agents/skills").join(name);
        std::fs::create_dir_all(&folder).unwrap();
        std::fs::write(
            folder.join("SKILL.md"),
            format!("---\nname: {name}\n---\nBody\n"),
        )
        .unwrap();
    }
    let lock = home.join(".agents/.skill-lock.json");
    let mut entries: serde_json::Value =
        serde_json::from_slice(&std::fs::read(&lock).unwrap()).unwrap();
    entries["skills"]["ghost"] = entries["skills"]["gamma"].clone();
    std::fs::write(&lock, serde_json::to_vec(&entries).unwrap()).unwrap();
    let (all, _) = write_answer(&client, "fix", serde_json::json!({"all": true})).await;
    assert_eq!(
        all,
        serde_json::json!({
            "untrusted": ["changed[].skill", "changed[].where", "left[].skill", "left[].why"],
            "changed": [{"skill": "broken", "where": "global/codex", "fixed": "SKILL.md header"}],
            "left": [
                {"skill": "blank-a", "why": "missing required frontmatter field: description"},
                {"skill": "blank-b", "why": "missing required frontmatter field: description"},
                {"skill": "ghost", "why": "A lock file lists it, but its folder is missing."},
            ],
            "undo": "<undo>",
        })
    );
    assert!(!std::fs::read_to_string(&codex_broken)
        .unwrap()
        .contains("description: Use this:"));
    let (ghost, _) = write_answer(&client, "fix", serde_json::json!({"skills": ["ghost"]})).await;
    assert_eq!(
        ghost["left"],
        serde_json::json!([{"skill": "ghost", "why": "A lock file lists it, but its folder is missing."}])
    );
    // A ref answers for its own copy, not for a sibling's broken link.
    std::os::unix::fs::symlink(home.join("nowhere"), home.join(".claude/skills/broken")).unwrap();
    let (own, _) = write_answer(&client, "fix", serde_json::json!({"skills": [global_ref]})).await;
    assert_eq!(
        own["unchanged"],
        serde_json::json!([{"skill": "broken", "why": "nothing to fix"}]),
        "{own}"
    );

    let shared = home.join(".agents/skills/gamma/SKILL.md");
    let (split, handle) =
        write_answer(&client, "split", serde_json::json!({"skills": ["gamma"]})).await;
    let agents = [
        "claude-code",
        "codex",
        "opencode",
        "pi",
        "cursor",
        "grok-build",
    ];
    assert_eq!(
        split,
        serde_json::json!({
            "untrusted": ["changed[].skill", "changed[].from", "changed[].to", "warnings"],
            "changed": agents.map(|agent| {
                serde_json::json!({"skill": "gamma", "from": "global", "to": format!("global/{agent}")})
            }),
            "warnings": ["npx skills update only updates the Universal copy. Skill Studio updates unedited copies from the same source. Undo updates from Activity. Copies from another source stay unchanged and keep Update available."],
            "undo": "<undo>",
        })
    );
    assert!(!shared.exists());
    for root in [".claude/skills", ".codex/skills", ".cursor/skills"] {
        let copy = home.join(root).join("gamma");
        assert!(
            copy.join("SKILL.md").is_file() && !copy.is_symlink(),
            "{root}"
        );
    }
    let (again, _) = write_answer(&client, "split", serde_json::json!({"skills": ["gamma"]})).await;
    assert_eq!(
        again["unchanged"],
        serde_json::json!([{"skill": "gamma", "why": "no shared copy an agent reads"}])
    );
    let (undone, _) = write_answer(&client, "undo", undo(handle)).await;
    assert_eq!(
        undone["changed"],
        serde_json::json!([{"skill": "gamma", "where": "global", "undid": "split"}])
    );
    assert!(shared.is_file() && home.join(".claude/skills/gamma").is_symlink());
    assert!(!home.join(".codex/skills/gamma").exists());

    let review = serde_json::json!({"skills": ["gamma"], "date": "2027-01-01"});
    let (set, _) = write_answer(&client, "set_review", review.clone()).await;
    assert_eq!(
        set,
        serde_json::json!({
            "untrusted": ["changed[].skill"],
            "changed": [{"skill": "gamma", "review": "2027-01-01"}],
            "undo": "<undo>",
        })
    );
    let (again, _) = write_answer(&client, "set_review", review.clone()).await;
    assert_eq!(
        again["unchanged"],
        serde_json::json!([{"skill": "gamma", "why": "already due 2027-01-01"}])
    );
    let clear = serde_json::json!({"skills": ["gamma"], "date": "none"});
    let (cleared, handle) = write_answer(&client, "set_review", clear.clone()).await;
    assert_eq!(
        cleared["changed"],
        serde_json::json!([{"skill": "gamma", "review": "none"}])
    );
    let (again, _) = write_answer(&client, "set_review", clear).await;
    assert_eq!(
        again["unchanged"],
        serde_json::json!([{"skill": "gamma", "why": "no review date"}])
    );
    let (undone, _) = write_answer(&client, "undo", undo(handle)).await;
    assert_eq!(undone["changed"][0]["undid"], "review_date_change");
    let (restored, _) = write_answer(&client, "set_review", review).await;
    assert_eq!(
        restored["unchanged"],
        serde_json::json!([{"skill": "gamma", "why": "already due 2027-01-01"}])
    );
    // A removed skill's saved date can still be cleared.
    write_answer(
        &client,
        "set_review",
        serde_json::json!({"skills": ["manual-only"], "date": "2027-01-01"}),
    )
    .await;
    std::fs::remove_dir_all(home.join(".claude/skills/manual-only")).unwrap();
    let (gone, _) = write_answer(
        &client,
        "set_review",
        serde_json::json!({"skills": ["manual-only"], "date": "none"}),
    )
    .await;
    assert_eq!(
        gone["changed"],
        serde_json::json!([{"skill": "manual-only", "review": "none"}])
    );
    let (bad, _) = write_answer(
        &client,
        "set_review",
        serde_json::json!({"skills": ["gamma"], "date": "next week"}),
    )
    .await;
    assert_eq!(bad["error"]["code"], "invalid_request", "{bad}");
    client.cancel().await.ok();

    // A project's Claude Code link to the shared folder would lose the
    // skill if the folder were split, so split refuses and changes nothing.
    let project = home.join("work/app");
    let link = project.join(".claude/skills/gamma");
    std::fs::create_dir_all(link.parent().unwrap()).unwrap();
    std::os::unix::fs::symlink(shared.parent().unwrap(), &link).unwrap();
    let (client, _) = connect(&[
        ("SKILL_STUDIO_HOME", home.to_str().unwrap()),
        ("SKILL_STUDIO_PROJECT", project.to_str().unwrap()),
    ])
    .await;
    let (refused, _) =
        write_answer(&client, "split", serde_json::json!({"skills": ["gamma"]})).await;
    assert_eq!(refused["error"]["code"], "unsupported", "{refused}");
    assert_eq!(
        refused["error"]["message"],
        "gamma: project:app/claude-code links to the copy at global; splitting it would remove the skill there."
    );
    assert!(shared.is_file() && link.is_symlink());
    client.cancel().await.ok();
}

/// Flow: an agent turns a shared skill off for pi and back on, sets
/// skills to manual for every agent and for one, and undoes each call; it
/// also asks to turn off a skill `OpenCode` reads from Claude Code's folder,
/// and to change pi's skills that `OpenCode` reads through links: one under
/// another name in a project's folder, one in its older `skill` folder.
/// Expectation: each answer is exactly the one below (B39); only the named
/// agent's settings or copy change, the other agents keep theirs, a skill
/// that cannot change for one agent alone is refused with the agents that
/// share it, a skill `OpenCode` denies by name is already off for it, and
/// pi can turn that denied skill back on after a park because `OpenCode`
/// would keep it off.
/// A failure means an agent cannot turn a skill off for one agent, or back
/// on, without losing it for the others.
#[tokio::test]
async fn schema_2_turn_off_turn_on_and_set_mode_answer_exactly_and_undo() {
    let (_home_dir, home) = live_home();
    let delta = |root: &str| home.join(root).join("delta/SKILL.md");
    for root in [".pi/agent/skills", ".config/opencode/skills"] {
        std::fs::create_dir_all(delta(root).parent().unwrap()).unwrap();
        std::fs::write(
            delta(root),
            "---\nname: delta\ndescription: One copy per agent.\n---\nBody.\n",
        )
        .unwrap();
    }
    let pi_skill = |name: &str| {
        let dir = home.join(".pi/agent/skills").join(name);
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(
            dir.join("SKILL.md"),
            format!("---\nname: {name}\ndescription: Pi's, linked from OpenCode.\n---\nBody.\n"),
        )
        .unwrap();
        dir
    };
    let project = home.join("work");
    let review_link = project.join(".opencode/skills/review");
    let solo_link = home.join(".config/opencode/skill/solo");
    for (target, link) in [("code-review", &review_link), ("solo", &solo_link)] {
        std::fs::create_dir_all(link.parent().unwrap()).unwrap();
        std::os::unix::fs::symlink(pi_skill(target), link).unwrap();
    }
    let hidden = home.join(".claude/skills/hidden/SKILL.md");
    std::fs::create_dir_all(hidden.parent().unwrap()).unwrap();
    std::fs::write(
        &hidden,
        "---\nname: hidden\ndescription: OpenCode denies it.\n---\nBody.\n",
    )
    .unwrap();
    std::fs::write(
        home.join(".config/opencode/opencode.json"),
        r#"{"permission":{"skill":{"hidden":"deny"}}}"#,
    )
    .unwrap();
    let (client, _) = connect(&[
        ("SKILL_STUDIO_HOME", home.to_str().unwrap()),
        ("SKILL_STUDIO_PROJECT", project.to_str().unwrap()),
    ])
    .await;
    let shared = home.join(".agents/skills/gamma/SKILL.md");
    let settings = home.join(".pi/agent/settings.json");
    let hidden_for_pi =
        || std::fs::read_to_string(&settings).is_ok_and(|text| text.contains("!gamma"));
    let pi = serde_json::json!({"skills": ["gamma"], "agent": "pi"});

    let (off, handle) = write_answer(&client, "turn_off", pi.clone()).await;
    assert_eq!(
        off,
        serde_json::json!({
            "untrusted": ["changed[].skill", "changed[].from", "changed[].to"],
            "changed": [{
                "skill": "gamma",
                "from": "global",
                "to": "off/pi",
                "kept_by": ["claude-code", "codex", "opencode", "cursor", "grok-build"],
            }],
            "open_sessions": {"state": "command", "command": "/reload"},
            "undo": "<undo>",
        })
    );
    assert!(shared.is_file() && hidden_for_pi());
    let history = schema_2_answer(
        &call_tool_result(&client, "history", serde_json::json!({"skill": "gamma"})).await,
    );
    let newest_handle = history["changes"]
        .as_array()
        .unwrap()
        .iter()
        .find_map(|change| change.get("undo").and_then(serde_json::Value::as_str))
        .unwrap_or_else(|| panic!("{history}"));
    assert_eq!(Some(newest_handle), handle.as_deref(), "{history}");

    let (again, _) = write_answer(&client, "turn_off", pi.clone()).await;
    assert_eq!(
        again,
        serde_json::json!({
            "untrusted": ["unchanged[].skill"],
            "changed": [],
            "unchanged": [{"skill": "gamma", "why": "already off for pi"}],
        })
    );

    let (undone, _) = write_answer(
        &client,
        "undo",
        serde_json::json!({"handle": newest_handle}),
    )
    .await;
    assert_eq!(
        undone["changed"],
        serde_json::json!([{
            "skill": "gamma",
            "from": "off/pi",
            "to": "on/pi",
            "undid": "agent_switch_off",
        }])
    );
    assert!(shared.is_file() && !hidden_for_pi());

    write_answer(&client, "turn_off", pi.clone()).await;
    let (on, handle) = write_answer(&client, "turn_on", pi.clone()).await;
    assert_eq!(
        on["changed"],
        serde_json::json!([{"skill": "gamma", "from": "off/pi", "to": "global"}])
    );
    assert!(!hidden_for_pi());
    let (again, _) = write_answer(&client, "turn_on", pi.clone()).await;
    assert_eq!(
        again["unchanged"],
        serde_json::json!([{"skill": "gamma", "why": "already on for pi"}])
    );
    write_answer(
        &client,
        "undo",
        serde_json::json!({"handle": handle.unwrap()}),
    )
    .await;
    assert!(hidden_for_pi());

    let manual = home.join(".claude/skills/manual-only/SKILL.md");
    let before = std::fs::read_to_string(&manual).unwrap();
    let mode = serde_json::json!({"skills": ["manual-only"], "mode": "manual"});
    let (set, handle) = write_answer(&client, "set_mode", mode.clone()).await;
    assert_eq!(
        set,
        serde_json::json!({
            "untrusted": ["changed[].skill"],
            "changed": [{"skill": "manual-only", "mode": "manual"}],
            "undo": "<undo>",
        })
    );
    assert!(std::fs::read_to_string(&manual)
        .unwrap()
        .contains("disable-model-invocation: true"));
    let (again, _) = write_answer(&client, "set_mode", mode).await;
    assert_eq!(
        again["unchanged"],
        serde_json::json!([{"skill": "manual-only", "why": "already manual"}])
    );
    let (undone, _) = write_answer(
        &client,
        "undo",
        serde_json::json!({"handle": handle.unwrap()}),
    )
    .await;
    assert_eq!(
        undone["changed"],
        serde_json::json!([{"skill": "manual-only", "where": "global", "undid": "invocation_change"}])
    );
    assert_eq!(std::fs::read_to_string(&manual).unwrap(), before);

    let manual_for_pi = serde_json::json!({"skills": ["delta"], "mode": "manual", "agent": "pi"});
    let (set, handle) = write_answer(&client, "set_mode", manual_for_pi).await;
    assert_eq!(
        set["changed"],
        serde_json::json!([{"skill": "delta", "where": "global/pi", "mode": "manual"}])
    );
    let manual_only = |root: &str| {
        std::fs::read_to_string(delta(root))
            .unwrap()
            .contains("disable-model-invocation: true")
    };
    assert!(manual_only(".pi/agent/skills") && !manual_only(".config/opencode/skills"));
    write_answer(
        &client,
        "undo",
        serde_json::json!({"handle": handle.unwrap()}),
    )
    .await;
    assert!(!manual_only(".pi/agent/skills"));

    let (shared_folder, _) = write_answer(
        &client,
        "turn_off",
        serde_json::json!({"skills": ["manual-only"], "agent": "cursor"}),
    )
    .await;
    assert_eq!(
        shared_folder["error"]["code"], "unsupported",
        "{shared_folder}"
    );
    for agent in ["Claude Code", "OpenCode", "Grok Build"] {
        assert!(
            shared_folder["error"]["message"]
                .as_str()
                .unwrap()
                .contains(agent),
            "{shared_folder}"
        );
    }
    assert!(manual.is_file());

    let (missing, _) = write_answer(
        &client,
        "turn_on",
        serde_json::json!({"skills": ["manual-only"], "agent": "pi"}),
    )
    .await;
    assert_eq!(missing["error"]["code"], "not_found", "{missing}");

    let review = home.join(".pi/agent/skills/code-review/SKILL.md");
    let before = std::fs::read_to_string(&review).unwrap();
    for (tool, arguments) in [
        (
            "set_mode",
            serde_json::json!({"skills": ["code-review"], "mode": "manual", "agent": "pi"}),
        ),
        // Alias side: the differently named link is its own skill (`review`).
        (
            "set_mode",
            serde_json::json!({"skills": ["review"], "mode": "manual", "agent": "opencode"}),
        ),
    ] {
        let agent = arguments["agent"].as_str().unwrap().to_owned();
        let (refused, _) = write_answer(&client, tool, arguments).await;
        assert_eq!(refused["error"]["code"], "unsupported", "{tool}: {refused}");
        let other = if agent == "opencode" {
            "pi"
        } else {
            "OpenCode"
        };
        assert!(
            refused["error"]["message"]
                .as_str()
                .unwrap()
                .contains(other),
            "{tool} for {agent}: {refused}"
        );
    }
    assert_eq!(std::fs::read_to_string(&review).unwrap(), before);
    assert!(review_link.join("SKILL.md").is_file());

    // Same-name link that OpenCode denies: pi can still change its own file.
    std::fs::write(
        home.join(".config/opencode/opencode.json"),
        r#"{"permission":{"skill":{"hidden":"deny","solo":"deny"}}}"#,
    )
    .unwrap();
    let solo = home.join(".pi/agent/skills/solo/SKILL.md");
    let solo_before = std::fs::read_to_string(&solo).unwrap();
    let (set, handle) = write_answer(
        &client,
        "set_mode",
        serde_json::json!({"skills": ["solo"], "mode": "manual", "agent": "pi"}),
    )
    .await;
    assert_eq!(
        set["changed"],
        serde_json::json!([{"skill": "solo", "where": "global/pi", "mode": "manual"}]),
        "{set}"
    );
    assert!(
        std::fs::read_to_string(&solo)
            .unwrap()
            .contains("disable-model-invocation: true"),
        "pi's file was not set to manual"
    );
    write_answer(
        &client,
        "undo",
        serde_json::json!({"handle": handle.unwrap()}),
    )
    .await;
    assert_eq!(std::fs::read_to_string(&solo).unwrap(), solo_before);

    // Park keeps the differently named link, which turning the skill back
    // on would bring back to life for an active OpenCode reader.
    let (parked, _) = write_answer(
        &client,
        "park",
        serde_json::json!({"skills": ["code-review"]}),
    )
    .await;
    assert_eq!(
        parked["changed"].as_array().map(Vec::len),
        Some(1),
        "{parked}"
    );
    let (refused, _) = write_answer(
        &client,
        "turn_on",
        serde_json::json!({"skills": ["code-review"], "agent": "pi"}),
    )
    .await;
    assert_eq!(
        refused["error"]["code"], "unsupported",
        "code-review: {refused}"
    );
    assert!(
        refused["error"]["message"]
            .as_str()
            .unwrap()
            .contains("OpenCode"),
        "code-review: {refused}"
    );
    assert!(!home.join(".pi/agent/skills/code-review").exists());
    assert!(
        !review_link.exists(),
        "code-review: OpenCode reads it again"
    );
    // OpenCode's deny key is the alias name (`review`), not the target's.
    std::fs::write(
        home.join(".config/opencode/opencode.json"),
        r#"{"permission":{"skill":{"hidden":"deny","solo":"deny","review":"deny"}}}"#,
    )
    .unwrap();
    let (on, _) = write_answer(
        &client,
        "turn_on",
        serde_json::json!({"skills": ["code-review"], "agent": "pi"}),
    )
    .await;
    assert_eq!(
        on["changed"],
        serde_json::json!([{
            "skill": "code-review",
            "from": "parked/pi",
            "to": "global/pi"
        }]),
        "{on}"
    );
    assert!(home.join(".pi/agent/skills/code-review/SKILL.md").is_file());
    let (parked, _) = write_answer(
        &client,
        "park",
        serde_json::json!({"skills": ["code-review"]}),
    )
    .await;
    assert_eq!(
        parked["changed"].as_array().map(Vec::len),
        Some(1),
        "{parked}"
    );

    // Same-name link that OpenCode still denies: park removes the link, and
    // pi can turn the skill back on because OpenCode would keep it off.
    let (parked, _) = write_answer(&client, "park", serde_json::json!({"skills": ["solo"]})).await;
    assert_eq!(
        parked["changed"].as_array().map(Vec::len),
        Some(1),
        "{parked}"
    );
    assert!(!solo_link.exists(), "solo: park left OpenCode's link");
    let (on, _) = write_answer(
        &client,
        "turn_on",
        serde_json::json!({"skills": ["solo"], "agent": "pi"}),
    )
    .await;
    assert_eq!(
        on["changed"],
        serde_json::json!([{"skill": "solo", "from": "parked/pi", "to": "global/pi"}]),
        "{on}"
    );
    assert!(home.join(".pi/agent/skills/solo/SKILL.md").is_file());

    // Park pi's copy again before adding another solo folder, then clear the
    // deny: restoring OpenCode's own link would shadow Claude Code's copy.
    let (parked, _) = write_answer(&client, "park", serde_json::json!({"skills": ["solo"]})).await;
    assert_eq!(
        parked["changed"].as_array().map(Vec::len),
        Some(1),
        "{parked}"
    );
    std::fs::write(
        home.join(".config/opencode/opencode.json"),
        r#"{"permission":{"skill":{"hidden":"deny"}}}"#,
    )
    .unwrap();
    let solo_fallback = home.join(".claude/skills/solo/SKILL.md");
    std::fs::create_dir_all(solo_fallback.parent().unwrap()).unwrap();
    std::fs::write(
        &solo_fallback,
        "---\nname: solo\ndescription: fallback\n---\n\nFallback.\n",
    )
    .unwrap();
    let (refused, _) = write_answer(
        &client,
        "turn_on",
        serde_json::json!({"skills": ["solo"], "agent": "pi"}),
    )
    .await;
    assert_eq!(refused["error"]["code"], "unsupported", "{refused}");
    assert!(
        refused["error"]["message"]
            .as_str()
            .unwrap()
            .contains("OpenCode"),
        "{refused}"
    );
    assert!(!home.join(".pi/agent/skills/solo").exists());

    let (denied, _) = write_answer(
        &client,
        "turn_off",
        serde_json::json!({"skills": ["hidden"], "agent": "opencode"}),
    )
    .await;
    assert_eq!(
        denied["unchanged"],
        serde_json::json!([{"skill": "hidden", "why": "already off for opencode"}]),
        "{denied}"
    );
    assert!(hidden.is_file());
    client.cancel().await.ok();
}

/// The tools an agent sees by default, read-only ones first. A change to
/// this list changes what every client loads into context.
const READ_TOOLS: &[&str] = &[
    "overview",
    "skills",
    "skill",
    "skill_lists",
    "extras",
    "usage",
    "history",
    "packs",
    "check_updates",
    "listing",
    "skill_links",
    "skill_sessions",
    "doctor",
    "scan",
    "diagnose",
    "skill_usage",
    "list_events",
    "diagnose_conflict",
    "outdated",
    "review_due",
    "library",
    "invocation_mismatches",
    "pack_list",
    "pack_show",
    "recovery_list",
];
const WRITE_TOOLS: &[&str] = &[
    "unfork",
    "pull_upstream",
    "fork",
    "invocation",
    "restore_event",
    "fix",
    "update",
    "remove",
    "add",
    "park",
    "turn_off",
    "turn_on",
    "set_mode",
    "split",
    "unpark",
    "undo",
    "review_set",
    "review_clear",
    "set_review",
    "report_problem",
    "pack_add",
    "pack_remove",
    "pack_switch_source",
    "pack_restore",
    "pack_export",
    "recovery_drop",
];

/// Flow: list tools with the default environment.
/// Expectation: exactly the read and write tools above; each read tool has
/// `readOnlyHint: true`; each write tool has `readOnlyHint: false` and a
/// description that says how to undo it; only `remove`, `pack_remove`,
/// `recovery_drop`, `unfork` and the schema 2 writes (which move or
/// replace what is there) are destructive.
/// A failure here means a client may auto-approve a write, warn on a read,
/// or show an agent a write with no way back.
#[tokio::test]
async fn tools_list_publishes_hints_and_an_undo_for_every_write() {
    let home = materialized_fixture("basic");
    let (client, _) = connect(&[("SKILL_STUDIO_HOME", home.to_str().unwrap())]).await;
    let tools = client.list_all_tools().await.expect("list tools");
    client.cancel().await.ok();

    let mut listed: Vec<&str> = tools.iter().map(|t| t.name.as_ref()).collect();
    listed.sort_unstable();
    let mut expected: Vec<&str> = READ_TOOLS.iter().chain(WRITE_TOOLS).copied().collect();
    expected.sort_unstable();
    assert_eq!(listed, expected, "dev tools leaked or a tool went missing");

    let library_rule = tools
        .iter()
        .find(|tool| tool.name == "library")
        .unwrap()
        .description
        .as_deref()
        .unwrap()
        .lines()
        .last()
        .unwrap();
    for tool in &tools {
        let name = tool.name.as_ref();
        let annotations = tool
            .annotations
            .as_ref()
            .unwrap_or_else(|| panic!("{name} has no annotations"));
        let description = tool.description.as_deref().unwrap_or_default();
        if name == "library" {
            for phrase in [
                "One call",
                "counts",
                "uses per skill",
                "agents",
                "modes",
                "sources",
                "copies",
                "once per session",
                "a sub-agent log is its own session",
                "resumed or forked session copies and names no longer in the library do not count",
            ] {
                assert!(description.contains(phrase), "{description}");
            }
            assert_eq!(description.lines().count(), 2);
        } else if name == "skill_usage" {
            assert_eq!(description.lines().last(), Some(library_rule));
        } else if name == "scan" {
            assert!(!description.contains("Call this first"));
        }
        if READ_TOOLS.contains(&name) {
            assert_eq!(annotations.read_only_hint, Some(true), "{name}");
        } else {
            assert_eq!(annotations.read_only_hint, Some(false), "{name}");
            assert!(
                description.to_lowercase().contains("undo"),
                "{name}'s description does not say how to undo it: {description}"
            );
            assert_eq!(
                annotations.destructive_hint,
                Some(matches!(
                    name,
                    "remove"
                        | "pack_remove"
                        | "recovery_drop"
                        | "unfork"
                        | "park"
                        | "unpark"
                        | "turn_off"
                        | "turn_on"
                        | "set_mode"
                        | "fix"
                        | "split"
                        | "update"
                        | "set_review"
                        | "undo"
                )),
                "{name}'s destructive hint"
            );
        }
    }
    std::fs::remove_dir_all(&home).ok();
}

/// Calls one tool and returns the whole result: `structuredContent`, the
/// text block, `isError` and `_meta`.
async fn call_tool_result(
    client: &RunningService<RoleClient, CountingClient>,
    tool: &'static str,
    arguments: serde_json::Value,
) -> rmcp::model::CallToolResult {
    let params =
        CallToolRequestParams::new(tool).with_arguments(arguments.as_object().unwrap().clone());
    client
        .call_tool(params)
        .await
        .unwrap_or_else(|e| panic!("call_tool({tool}) should reach the tool: {e}"))
}

/// The answer of a schema 2 tool: checks the shape every answer shares
/// (`untrusted` first, the text block an identical compact copy, `_meta`
/// with schema 2 and no project list) and returns `structuredContent`.
fn schema_2_answer(result: &rmcp::model::CallToolResult) -> serde_json::Value {
    let structured = result.structured_content.clone().unwrap();
    assert_eq!(
        structured
            .as_object()
            .unwrap()
            .keys()
            .next()
            .map(String::as_str),
        Some("untrusted"),
        "{structured}"
    );
    let text = result.content[0].as_text().unwrap().text.clone();
    assert_eq!(
        text,
        structured.to_string(),
        "the text block is the same compact JSON"
    );
    let meta = serde_json::to_value(result.meta.as_ref().unwrap()).unwrap();
    assert_eq!(meta["skill-studio/schema"], 2, "{meta}");
    assert!(meta["skill-studio/correlation_id"].is_string(), "{meta}");
    let scope = &meta["skill-studio/scope"];
    assert!(
        scope["id"].is_string() && scope["home"].is_string(),
        "{meta}"
    );
    assert!(scope.get("projects").is_none(), "{meta}");
    structured
}

/// Flow: an agent calls every read-only tool on a home with skills, uses,
/// packs and history.
/// Expectation: the home is byte for byte the same afterwards (B46).
/// A failure means a tool marked read-only writes, so a client that
/// auto-approves reads lets it change the person's files.
#[tokio::test]
async fn every_read_only_tool_leaves_the_home_unchanged() {
    let (_home_dir, home) = live_home();
    record_claude_skill_use(&home, "gamma");
    let (client, _) = connect(&[("SKILL_STUDIO_HOME", home.to_str().unwrap()), ("PATH", "")]).await;
    let read = |name: String, args: serde_json::Value| {
        let client = &client;
        async move {
            let params = CallToolRequestParams::new(name.clone())
                .with_arguments(args.as_object().unwrap().clone());
            let result = client
                .call_tool(params)
                .await
                .unwrap_or_else(|e| panic!("{name}: {e}"));
            assert_ne!(
                result.is_error,
                Some(true),
                "{name}: {:?}",
                result.structured_content
            );
        }
    };
    // The schema 2 reads on a home Skill Studio never wrote to: no lock
    // files, no history yet. The schema 1 reads take the lease that
    // creates Skill Studio's lock file (`lease.rs`), so they run below,
    // after a write made it.
    let fresh = complete_folder_tree(&home);
    for name in [
        "overview",
        "skills",
        "skill",
        "skill_lists",
        "extras",
        "usage",
        "history",
        "packs",
        "check_updates",
    ] {
        let args = if name == "skill" {
            serde_json::json!({"name": "gamma"})
        } else {
            serde_json::json!({})
        };
        read(name.to_owned(), args).await;
        assert_eq!(
            fresh,
            complete_folder_tree(&home),
            "{name} changed a fresh home"
        );
    }
    let done = call_tool(
        &client,
        "park",
        serde_json::json!({"skills": ["manual-only"]}),
    )
    .await;
    assert!(done.get("error").is_none(), "{done}");
    let tools = client.list_all_tools().await.expect("list tools");
    let read_only: Vec<String> = tools
        .iter()
        .filter(|tool| {
            tool.annotations
                .as_ref()
                .is_some_and(|hints| hints.read_only_hint == Some(true))
        })
        .map(|tool| tool.name.to_string())
        .collect();
    assert!(read_only.len() >= READ_TOOLS.len(), "{read_only:?}");
    let before = complete_folder_tree(&home);
    for name in &read_only {
        let args = match name.as_str() {
            "skill" => serde_json::json!({"name": "gamma"}),
            "skill_links" => serde_json::json!({"skill": "gamma"}),
            "pack_show" => serde_json::json!({"source": "owner/gamma"}),
            _ => serde_json::json!({}),
        };
        read(name.clone(), args).await;
        assert_eq!(
            before,
            complete_folder_tree(&home),
            "{name} changed the home"
        );
    }
    client.cancel().await.ok();
}
