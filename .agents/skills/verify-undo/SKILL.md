---
name: verify-undo
description: Model-check Undo (Activity Undo, `skill-studio restore`, MCP `restore_event`) with TLA+, so that a crash between two steps never leaves a change shown as undone when no undo finished. Use when a change touches `restore_event_body`, `recover_interrupted`, the desktop's Undo command, the `reverted_by` claim, or the order of the writes around them, and before you report such a change as done.
---

# Verify Undo

Undo is the safety net under every write Skill Studio makes. This skill checks
one promise of it in every order of steps, including a crash between any two
of them. A test checks the crash points someone thought of; the model checker
(TLC) tries them all, inside the bounds below.

## What is checked

**The rule (`NoStrandedUndo`).** Once no write is running and the next write
has done its recovery, a change is shown as undone only if an undo of it
finished.

**The harm when it breaks.** The change can never be undone. Activity shows it
as undone and offers no Undo, the CLI answers `this event was already
reverted` (also with `--force`), and the files were never put back.

Two more rules ride along. An undo is recorded as finished only when the
files are back as they were before the change, and no step of an undo or of
recovery moves them afterwards (`UndoneMeansFilesBack`). The undo need not
have written them itself: a retry finishes with no write when an earlier
attempt already put them back. This is about the change's main path only; see "Not
covered". A finished undo keeps its claim, so a change cannot be undone twice
(`FinishedUndoKeepsClaim`).

Before publishing, `CorePreparesRepairPublication` stores the proposed file identity. Right after the file lands, before the folder sync, `CoreRecordsRepairPublication` records success. The displaced inode stays available to its editor, beside the skill folder. Recovery settles each pending row on its own: an unreadable or missing file, or a preserved editor save, leaves that row interrupted and never blocks other changes, and a repair that never reached the file is marked as having nothing to undo. Undo of a change whose recovery file holds a later editor save refuses and names that file.

The model is [model/UndoClaim.tla](model/UndoClaim.tla). It follows one change
through the core's Undo, which the desktop app, the CLI and MCP all run, and
through the recovery passes of the next write and of desktop startup.
[CHART.md](CHART.md) shows the flow as a state chart in the user's words.

## Run it

```bash
.agents/skills/verify-undo/check
```

It takes about 15 seconds. It needs Java 11 or later (`brew install openjdk`,
or set `JAVA`). The first run downloads TLC 1.7.4 to
`~/.cache/skill-studio/` and checks its SHA-256; set `TLA2TOOLS` to use a jar
you already have. It needs no Rust build and writes nothing in the repo.

CI runs it on every pull request: the `verify-undo` job in
`.github/workflows/rust.yml`.

Exit 0 means every rule holds, every deliberate break is caught, and the
covered code is the text the model was confirmed against. Exit 1 means one of
those is not true. There is no list of excused failures.

## Read the result

Each line starts with one of these words.

| Line      | Meaning                                                                   | What to do                                              |
| --------- | ------------------------------------------------------------------------- | ------------------------------------------------------- |
| `PASS`    | The rule holds in every state, or a deliberate break was caught.          | Nothing.                                                |
| `FAIL`    | A rule breaks, or a deliberate break was not caught.                      | Read the path. Decide: real bug or model error (below). |
| `CHANGED` | A covered function differs from the text the model was confirmed against. | See "When the covered code changes".                    |

A `FAIL` prints the rule in plain words and the shortest path to the break,
one step per line, with the model action in brackets. To see the path as a
chart, or a whole flow, read the result with the `/pstack-statechart` skill:
give it `model/UndoClaim.tla`, the chart config `model/UndoClaim.chart.cfg`
and the view `model/view.mjs`, which holds the user's words for each state and
step. The chart config uses smaller bounds than the check, which has more
states than a chart can show.

### A real bug or a model error?

1. For each step of the path, open the function that the action mirrors (the
   table below, or `mirrors` in [covered.json](covered.json)). Check that the
   code does that step, in that order, as its own durable write. One SQL
   statement or one file swap is one step.
2. If the code does not do a step, does it in another order, or does two
   steps inside one SQL transaction, the model is wrong. Fix the model and
   run the check again.
3. If every step matches the code, replay the path with the
   `verify-skill-studio` skill: the built CLI in a throwaway home. A step
   that only a crash can cause is one SQL statement; write it with `sqlite3`
   on `<home>/.local/share/skill-studio/history/events.sqlite3`, copied from
   the code. If the replay shows the harm, it is a real bug.
4. For a real bug: fix the code. Do not weaken the rule, do not shrink the
   model until it passes, and do not add an exception so the check exits 0.
   If the fix cannot be in the same change, file the bug with the path and
   leave the check failing: a red check is the true state of the code.

## Does my change touch the verified code?

Run the check. A `CHANGED` line names each covered function your change
touched. The covered functions, and the model actions that mirror each:

| File                                                   | Function                                                                                                                                                                             | Model actions                                                                                                              |
| ------------------------------------------------------ | ------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------ | -------------------------------------------------------------------------------------------------------------------------- |
| `crates/skill-studio-core/src/ops.rs`                  | `restore_event_body`, `inverse_of_a_cut_off_change`, `recover_saved_entries`, `changed_since`                                                                                        | every `Core…` action: checks, record, claim, run the original installer for a fork, write, restore its agent links, finish |
| `crates/skill-studio-core/src/ops/previous_history.rs` | `quarantine_folder`                                                                                                                                                                  | `CoreWritesAtOnce` moves whole folders into quarantine for Add, removal and Split.                                         |
| `crates/skill-studio-core/src/ops.rs`                  | `project_marker_is_spent`                                                                                                                                                            | `CoreWritesAtOnce` removes the note that names a project after its last parked copy is back.                               |
| `crates/skill-studio-core/src/ops/previous_history.rs` | `remove_parked_note`                                                                                                                                                                 | `CoreWritesAtOnce` removes the origin note of a copy that a turn-off parked, with the other copies of the Split.           |
| `crates/skill-studio-core/src/ops/previous_history.rs` | `original_file`, `saved_folder`, `split_copy_matches`, `registered_split`, `split_restore`                                                                                           | `CoreChecks` verifies the shared folder, registered agent copies, links and backups before resuming a Split reversal.      |
| `crates/skill-studio-core/src/ops/previous_history.rs` | `split_update_matches`                                                                                                                                                               | `CoreChecks` verifies that each changed copy belongs to this agent and source in both directions.                          |
| `crates/skill-studio-core/src/ops/previous_history.rs` | `install_inverse`, `unchanged_since`                                                                                                                                                 | `CoreChecks` binds the saved links to the added folder and checks for later edits, including on retry.                     |
| `crates/skill-studio-core/src/ops/previous_history.rs` | `original_copy`, `invocation_files`, `file_inverse`                                                                                                                                  | `CoreChecks` verifies the invocation or listing files, their owner and their backups.                                      |
| `crates/skill-studio-core/src/listing_setting_edit.rs` | `restore`, `remove_file`                                                                                                                                                             | `CoreWritesAtOnce` replaces or removes a verified settings file. A changed file takes `CoreWriteFails`.                    |
| `crates/skill-studio-core/src/ops/previous_history.rs` | `newer_change`                                                                                                                                                                       | `CoreChecks` can refuse a stale action. The model does not simulate the two histories.                                     |
| `crates/skill-studio-core/src/ops/previous_history.rs` | `restore_previous_history`, `previous_history_refusal`, `begin_recovery`, `published_retry`, `verify_folders`, `guarded_inverse`, `original_parent`, `folder_inverse`, `owns_backup` | `YouAskCoreToUndo` assumes one writer. `CoreChecks` covers a retry after the exchange. The model tracks one history.       |
| `crates/skill-studio-core/src/ops/previous_history.rs` | `link_repair_matches`, `original_agent_link`, `restore_retry`, `converted_link`                                                                                                      | `CoreChecks` verifies the link, both folder records and any interrupted Undo before `CoreResumesLinkUndo`.                 |
| `crates/skill-studio-core/src/ops_materialize.rs`      | `repair_inverse`                                                                                                                                                                     | `CoreChecks` compares the saved change with either direction of the repair.                                                |
| `crates/skill-studio-core/src/ops_materialize.rs`      | `undo_link`, `reconcile_link`                                                                                                                                                        | `CoreSavesLinkChoice` precedes `CoreFinishesDone`. `RefreshFollowsLinkChoice` can reverse a partial write.                 |
| `crates/skill-studio-core/src/ops/previous_history.rs` | `original_agent_folder`                                                                                                                                                              | `CoreChecks` verifies the original agent folder.                                                                           |
| `crates/skill-studio-core/src/ops_materialize.rs`      | `previous_conversion`, `restore_shared_folder`, `remove_verified_links`                                                                                                              | `CoreChecks`, `CoreResumesLinkUndo`, `CoreStagesFolderLink`, `CoreExchangesFolder`, `CoreClearsDisplacedLinks`             |
| `crates/skill-studio-host/src/history.rs`              | `finish_conversion_undo`, `unregister_converted_root`                                                                                                                                | `CoreSavesLinkChoice` retires the active record. `CoreFinishesDone` retires the original one.                              |
| `crates/skill-studio-core/src/ops_independent_copy.rs` | `previous_copy_matches`, `previous_folder_matches`, `undo_payload`, `undo_paths`                                                                                                     | `CoreChecks` verifies the copy and settings. `CoreRecordsRestoreRow` saves the link and ownership for retries.             |
| `crates/skill-studio-core/src/ops_independent_copy.rs` | `undo`                                                                                                                                                                               | the core steps for an independent copy: record, claim, write, then release and fail, or finish                             |
| `crates/skill-studio-core/src/ops.rs` and `events.rs`  | `completed_restore_receipt`, `active_restore_target`                                                                                                                                 | the early lookup for a completed Undo                                                                                      |
| `crates/skill-studio-core/src/ops.rs`                  | `apply_backup_content`, `restore_write_dir`, `restore_write_dir_dated`                                                                                                               | `CoreOpensSwapPlan`, `CoreWritesAtOnce`, `CoreClosesPlan`                                                                  |
| `crates/skill-studio-core/src/fsops.rs`                | `swap`                                                                                                                                                                               | `CoreOpensSwapPlan`, `CoreWritesAtOnce`, `CoreWriteFails`                                                                  |
| `crates/skill-studio-core/src/ops_remove.rs`           | `remove_tree_best_effort`                                                                                                                                                            | `CoreStartsWrite`, `CoreEndsWrite`                                                                                         |
| `crates/skill-studio-core/src/events.rs`               | `recover_interrupted`, `release_restore_claim`                                                                                                                                       | `RecoveryReleasesClaim`, `RecoveryMarksRowInterrupted`                                                                     |
| `crates/skill-studio-core/src/events.rs`               | `settle`                                                                                                                                                                             | every action that sets a row's status                                                                                      |
| `crates/skill-studio-core/src/ports.rs`                | `begin_undo_with_hold`, `begin_previous_history`, `begin_inner`                                                                                                                      | recovery before a new mutation, rows then journal. Older changes require an empty journal                                  |
| `crates/skill-studio-core/src/ports.rs`                | `take`, `acquire_exclusive`                                                                                                                                                          | one writer at a time (the home lease)                                                                                      |
| `crates/skill-studio-core/src/journal.rs`              | `reconcile_scope_journal`, `reconcile`, `reverse_steps`                                                                                                                              | the three `Recovery…` actions that put a swapped folder back and close the plan                                            |
| `crates/skill-studio-host/src/history.rs`              | `record`, `claim_revert`, `release_revert`                                                                                                                                           | `CoreRecordsRestoreRow`, `CoreClaims`, the two release actions                                                             |
| `crates/skill-studio-host/src/history.rs`              | `held_restore_claims`, `pending`, `finish`                                                                                                                                           | which claims recovery releases, which rows it marks                                                                        |
| `apps/desktop/src-tauri/src/skills/event_store.rs`     | `has_unfinished_changes`, `reconcile_at_startup`                                                                                                                                     | `DesktopAppStarts`, then `RecoveryMarksRowInterrupted`                                                                     |
| `apps/desktop/src-tauri/src/skills/event_commands.rs`  | `core_restore_event_at`, `core_restore_in`                                                                                                                                           | `YouAskCoreToUndo`: Activity Undo and a toast's Undo, once per skill                                                       |
| `apps/desktop/src-tauri/src/lib.rs`                    | `recover_at_startup`, `run_startup_recovery`, `reconcile_event_store_at_startup`, `reconcile_core_journal_at_startup`                                                                | `DesktopAppStarts` and the recovery steps it runs, then `RecoveryEnds`                                                     |

Also run the check when you add a new writer of `reverted_by`, a new status
for a restore row, or a new recovery pass, even when no line above changes:
the model then misses a step, and only you know it.

## When the covered code changes

`covered.json` is the record of what the model was confirmed against: each
covered function with the SHA-256 of its text. The hashes are the sync
record, because PRs are squash-merged and a branch commit would not survive.
`accepted_on_top_of` is the commit on `main` that the accepted text was based
on. When a branch changes a covered function and accepts it, the accepted text
is that commit plus the branch's change, not the commit alone.

1. Read your diff of each function a `CHANGED` line names.
2. If it changes what is written, or the order, change the matching action
   in `model/UndoClaim.tla` the same way. Keep one action per durable step.
   If it changes neither (a rename, a log line, a new read), the model stays.
3. Run the check. A `FAIL` here is your change breaking the rule: go to
   "A real bug or a model error?".
4. Only when the model describes the code as it is now, run
   `.agents/skills/verify-undo/check --accept`. It records the new hashes and
   sets `accepted_on_top_of` to the branch's merge base with `origin/main`.
   Never run it to make a `CHANGED` line go away
   without step 1 to 3.
5. If you added or removed a durable step, update the table above,
   `mirrors` in `covered.json`, the words in [words.json](words.json) and
   `model/view.mjs`, and draw [CHART.md](CHART.md) again with
   `/pstack-statechart`.

## The check can fail

A check that was never seen failing proves nothing. The spec has six
switches (`Mutations`), each one edit to the real code:

- recovery skips the release, releases a finished undo's claim, or uses the
  query from before
  [issue 796](https://github.com/sergical/skill-studio/issues/796), which
  missed a claim whose restore row was never recorded or was recorded as
  failed;
- the core claims before it records, records a failure before it releases,
  or records success before it writes the files. The first two are the order
  the desktop's own Undo had until
  [issue 787](https://github.com/sergical/skill-studio/issues/787) was fixed.

Every run turns each on and requires the rule it guards to break. Most run
alone. Recovery now repairs a claim left by either wrong order, so those
two run paired with the query from before issue 796: the pair must break
`NoStrandedUndo`, which shows that the wider query is what repairs it, and
each of the two alone must hold every rule, which shows that recovery
repairs it. Each of the three rules has a switch that breaks it, and the
check fails if that stops being true. A `FAIL mutation …`
line means a rule stopped being able to fail: the model lost the step that
rule depends on.

The check also fails when a model action names no watched function, and when
`covered.json` names an action the model does not have. The rules and the
bounds are written in `check` itself, so a run cannot check fewer of them.

## Bounds and assumptions

- One change, 3 Undo requests, 2 crashes, and each way of writing the files
  below. 31,687 states, and all of them are checked. A pass covers these bounds, not every history.
- Every run starts clean: the change is not marked undone, no undo of it was
  ever recorded, and its files are as it left them. A mark that an older
  build left behind is outside the model. The known one, from a desktop
  build before the fix for issue 787 that died in one of its two gaps, is a
  claim whose restore row is missing or failed; recovery releases it since
  [issue 796](https://github.com/sergical/skill-studio/issues/796).
- Only Undo and recovery move the files. A user or another tool editing them
  between two attempts is not modeled.
- A crash is the only fault: the process dies between two durable steps and
  what it wrote stays. A single SQL statement that fails while the process
  lives is not modeled, apart from the file write itself. One consequence is
  known: the core ignores a failed release and can then record the undo as
  failed with the claim still held. The next write's recovery releases it
  ([issue 796](https://github.com/sergical/skill-studio/issues/796)), but
  until then the change shows as undone.
- One writer at a time. Every writer takes the exclusive home lease, an OS
  file lock (`crates/skill-studio-host/src/lease.rs`). Desktop startup holds
  it across its whole recovery. The model assumes the lock works.
- Outside a whole-folder exchange, files are in one of three states: as the change left them, as they
  were before it, or neither (`partial`). Every write may land at once or be
  caught half way, by a crash or by an error. Where the code writes in one
  atomic operation, the half-way state cannot happen, so the model allows
  more than the code does, never less: a rule that holds in the model holds
  for that code. `partial` stands for every half-written state; the model
  does not tell them apart.
- For an imported agent link, `partial` means the link changed while
  the active history still has the old choice. Refresh can reverse that
  write. A retry checks the link and the interrupted attempt before it
  resumes. Undo saves the active choice first. The previous history
  saves its choice and finishes the restore row in one transaction.
- A whole-folder Undo stages the original link (`staged`) and exchanges it
  with the folder (`exchanged`). Removing each displaced link leaves the
  same recovery path. After the last directory is gone (`partial`), Undo
  removes the active folder record. The older record and the finished
  Undo commit together.
- Undoing a local fork runs the original installer, restores the archived
  folder, and recreates agent links. The check allows the installer to stop
  with the folder or the links only partly restored.
- The core's folder swap runs under a journal plan (`WriteShapes`). Recovery,
  and desktop startup, put back what an unfinished swap replaced, which can
  also be caught half way, and close the plan in a second write.

## Not covered

- What the files hold. The model knows that the files were put back, not
  that the write reproduced the old tree byte for byte. One gap seen while
  reading the code, not checked here: `read_backup_files` in `history.rs`
  returns files and links only, so an empty folder inside a backed-up skill
  folder is not put back by an undo.
- A file read that fails for a reason other than "not found". One place
  matters. When an undo has to remove the change's path, `restore_event_body`
  treats any error from `symlink_metadata` as "already gone"
  (`Err(_) => Ok(())` in the `(None, None)` arm, the change's own path with
  no saved content). A passing I/O
  error there would let the core record the undo as finished with the path
  still present. The model's no-write step runs only when the files are
  back, so it cannot show this.
- Redo (an undo of a restore row). It runs the same code with the restore row
  as the change, but the model has one change only.
- Force retries: `restore_retry`, `displaced_data`, and which snapshot a Redo
  puts back after a forced retry.
- Events with several paths, links, lock rows or registry rows. The model has
  one path, the change's main one. For the other paths the core works on a
  best effort: it records an undo as finished even when a link or a copy
  could not be put back, and notes the error on the restore row.
- Resuming an independent copy's Undo after a crash
  (`ops_independent_copy.rs`, `recover_undo`). Recovery first releases its
  claim like any other; then this pass claims again, and either finishes
  only after the link is back or releases the claim. It also runs when an
  Undo failed after it moved the copy aside and left its row `pending`. The
  test `an_undo_cut_short_is_finished_by_the_next_write` covers it. In a
  previous Mac history, only the selected copy's verified Undo can resume.
- Backup expiry, `recovery drop`, and a journal plan that recovery cannot
  reverse.
- Park, Unpark and per-agent switches, including changes in a previous Mac
  history. Each records the opposite operation outside the backup restore
  sequence. Unpark writes `reverted_by` on a park row after the move
  (`ops.rs`, `unpark_body`). A switch uses the opposite completed event
  as its receipt and makes no claim.

## Files

- `check`: the one command. Python 3, standard library only.
- `model/UndoClaim.tla`: the model. `check` builds the configs it runs.
- `model/UndoClaim.chart.cfg`, `model/view.mjs`: smaller bounds and the
  user's words, for the chart.
- `covered.json`, `words.json`: the coverage record and the plain words the
  check prints.
- `CHART.md`: the state charts.
