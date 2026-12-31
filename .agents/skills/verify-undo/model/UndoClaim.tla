----------------------------- MODULE UndoClaim -----------------------------
(***************************************************************************)
(* Undo of one change in Skill Studio (Activity > Undo, `skill-studio      *)
(* restore`, the MCP tool `restore_event`), with a writer that can die     *)
(* between any two durable steps.                                          *)
(*                                                                         *)
(* One change T sits in the `events` table. Its files are as T left them.  *)
(* An Undo records a `restore` row, claims T by writing the row's id into  *)
(* T's `reverted_by` column, puts the files back, and finishes the row.    *)
(* Activity shows T as undone, and offers no Undo, whenever `reverted_by`  *)
(* is set.                                                                 *)
(*                                                                         *)
(* One piece of code undoes a change, whoever wrote it: the core's         *)
(* `restore_event_body` (crates/skill-studio-core/src/ops.rs). The desktop *)
(* app, the CLI and MCP all call it. The desktop app also runs a recovery  *)
(* pass when it starts (`DesktopAppStarts`).                               *)
(*                                                                         *)
(* Each action below is one durable step of that code: one SQL statement   *)
(* or one file operation. The comment on each action names the code it     *)
(* stands for. ../SKILL.md lists the same code as a table.                 *)
(***************************************************************************)
EXTENDS Naturals, FiniteSets

CONSTANTS
    MaxAttempts,  \* how many times someone asks for Undo
    MaxCrashes,   \* how many times a writer dies between two steps
    Break         \* code mutations switched on; {} is the code as written

ASSUME MaxAttempts \in Nat /\ MaxCrashes \in Nat

\* Each name mirrors one edit to the real code. `../check` turns them on,
\* alone or in the pairs it lists, and requires a rule to fail, so a pass is
\* known to mean something.
Mutations == {
    "recovery_skips_release",        \* events.rs recover_interrupted: drop the release loop
    "recovery_releases_done_claims", \* history.rs held_restore_claims: drop the status filter
    "recovery_keeps_failed_or_missing", \* history.rs held_restore_claims: the query before
                                     \* issue 796, which needed the restore row to be
                                     \* pending or interrupted
    "core_claim_before_record",      \* ops.rs restore_event_body: claim_revert above record
    "core_fail_finish_before_release", \* ops.rs restore_event_body: finish(Failed) above release_revert
    "core_finish_before_mutation"    \* ops.rs restore_event_body: finish(Done) above the file write
}
ASSUME Break \subseteq Mutations
Broken(m) == m \in Break

\* How the undo writes the files. It depends on the change, so it is fixed
\* for one run of the model.
\*   plain:          no journal: `write_atomic`, `remove_file`, or
\*                   `remove_tree_best_effort` deleting an installed folder
\*                   entry by entry.
\*   journaled_swap: `restore_write_dir` records a swap in a
\*                   journal plan, exchanges the folders, moves the old one
\*                   to quarantine, and finishes the plan. Recovery reverses
\*                   a plan that was never finished.
\*   imported_link: the link changes first. Refresh follows the active
\*                  choice, which is saved before the old history commits.
\*   imported_folder: stage the original link, exchange it with the
\*                    folder, clean up the displaced links, then retire
\*                    each history's folder settings.
\* Every write may land at once or be caught half way ("partial"). For a
\* write the code does in one atomic operation the half-way state cannot
\* happen, so the model allows more than the code does there, never less.
WriteShapes == {"plain", "journaled_swap", "owner_then_swap", "imported_link", "imported_folder"}

Attempts == 1..MaxAttempts
None == 0

VARIABLES
    revertedBy,  \* T's `reverted_by` column: None, or the restore row that claims T
    row,         \* row[r]: status of restore row r; "none" means the row was never recorded
    files,       \* "changed": as T left them.  "restored": as they were before T.
                 \* "partial": neither, an undo stopped half way through its write
    shape,       \* how the undo writes the files: one of WriteShapes
    plan,        \* "none", or the files an unfinished folder swap replaces
    pc,          \* the next step of the one writer that holds the home lease
    job,         \* what the session does: "undo", another "write", or the desktop "start"
    cur,         \* the restore id this writer allocated (process memory)
    force,       \* whether this Undo was asked with force (process memory)
    asked,       \* how many Undo requests were made so far
    crashes,     \* how many times a writer died so far
    recovered    \* TRUE once a core write session finished recovery after the last crash

vars == <<revertedBy, row, files, shape, plan, pc, job, cur, force, asked, crashes,
          recovered>>

Statuses == {"none", "pending", "done", "failed", "interrupted"}
Steps == {
    "idle",
    "rec_release", "rec_flip", "rec_journal", "rec_plan_close",
    "core_read", "core_record", "core_claim", "core_write", "core_policy_ready", "core_write_rest",
    "core_swap", "core_swap_rest", "core_plan_done", "core_finish", "core_repair_receipt", "core_repair_prepared",
    "core_exchange_folder", "core_clean_links",
    "core_owner_returned", "core_agent_links", "core_link_choice", "core_fail_release", "core_fail_finish"
}

TypeOK ==
    /\ revertedBy \in Attempts \cup {None}
    /\ row \in [Attempts -> Statuses]
    /\ files \in {"changed", "staged", "exchanged", "partial", "restored"}
    /\ shape \in WriteShapes
    /\ plan \in {"none", "changed", "partial", "restored"}
    /\ pc \in Steps
    /\ job \in {"none", "undo", "write", "start"}
    /\ cur \in Attempts \cup {None}
    /\ force \in BOOLEAN
    /\ asked \in 0..MaxAttempts
    /\ crashes \in 0..MaxCrashes
    /\ recovered \in BOOLEAN

Init ==
    /\ revertedBy = None
    /\ row = [r \in Attempts |-> "none"]
    /\ files = "changed"
    /\ shape \in WriteShapes
    /\ plan = "none"
    /\ pc = "idle"
    /\ job = "none"
    /\ cur = None
    /\ force = FALSE
    /\ asked = 0
    /\ crashes = 0
    /\ recovered = TRUE

Idle == pc = "idle"

\* The writer goes on to `next`. A session that ends forgets its job.
GoTo(next) ==
    /\ pc' = next
    /\ job' = IF next = "idle" THEN "none" ELSE job

(***************************************************************************)
(* The home lease. Every writer takes the exclusive lease on the home      *)
(* before it reads T (`WriteHold::take`, ports.rs), and desktop startup    *)
(* holds it across its recovery. So one writer runs at a time, and the     *)
(* model has one `pc`. The lease is an OS file lock                        *)
(* (crates/skill-studio-host/src/lease.rs); the model assumes it holds.    *)
(***************************************************************************)

(***************************************************************************)
(* A core write session starts.  ports.rs `MutationSession::begin_inner`:  *)
(* recover_interrupted, then reconcile_scope_journal, then the write.      *)
(* Undo enters through `begin_undo_with_hold`, which adds no scan.         *)
(***************************************************************************)

\* Someone asks to undo T: Activity > Undo, `skill-studio restore`, or the
\* MCP tool `restore_event`.
YouAskCoreToUndo ==
    /\ Idle
    /\ asked < MaxAttempts
    /\ asked' = asked + 1
    /\ cur' = asked + 1
    /\ force' \in BOOLEAN
    /\ job' = "undo"
    /\ pc' = IF revertedBy # None /\ row[revertedBy] = "done" THEN "core_read" ELSE "rec_release"
    /\ UNCHANGED <<revertedBy, row, files, shape, plan, crashes, recovered>>

\* Any other core write starts: park, install, update, remove, from the
\* desktop, the CLI or MCP. It runs the same recovery pass first.
AnotherWriteStarts ==
    /\ Idle
    /\ job' = "write"
    /\ pc' = "rec_release"
    /\ UNCHANGED <<revertedBy, row, files, shape, plan, cur, force, asked, crashes,
                   recovered>>

\* events.rs `recover_interrupted`, first loop: release every claim that no
\* finished restore holds (history.rs `held_restore_claims` and
\* `release_revert`). The query starts from the marked change, so it also
\* finds a claim whose restore row was never recorded ("none") or was
\* recorded as failed.
RecoveryReleasesClaim ==
    /\ pc = "rec_release"
    /\ LET held ==
            /\ revertedBy # None
            /\ CASE Broken("recovery_releases_done_claims") -> TRUE
                 [] Broken("recovery_keeps_failed_or_missing") ->
                        row[revertedBy] \in {"pending", "interrupted"}
                 [] OTHER -> row[revertedBy] # "done"
       IN revertedBy' = IF held /\ ~Broken("recovery_skips_release")
                            THEN None ELSE revertedBy
    /\ pc' = "rec_flip"
    /\ UNCHANGED <<row, files, shape, plan, job, cur, force, asked, crashes, recovered>>

\* events.rs `recover_interrupted`, second loop: one `finish(Interrupted)`
\* per pending Undo attempt. In-place frontmatter repairs can finish from their
\* recorded result; they are forward changes, outside the modeled Undo attempts.
\* An Undo attempt whose file never changed also gets a `rolled_back` mark, a
\* payload field outside this state: it only hides Redo of an Undo that never ran.
RecoveryMarksRowInterrupted ==
    /\ pc = "rec_flip"
    /\ \E r \in Attempts :
        /\ row[r] = "pending"
        /\ row' = [row EXCEPT ![r] = "interrupted"]
    /\ UNCHANGED <<revertedBy, files, shape, plan, pc, job, cur, force, asked, crashes,
                   recovered>>

RecoveryDoneWithRows ==
    /\ pc = "rec_flip"
    /\ \A r \in Attempts : row[r] # "pending"
    /\ pc' = "rec_journal"
    /\ UNCHANGED <<revertedBy, row, files, shape, plan, job, cur, force, asked, crashes,
                   recovered>>

\* journal.rs `reconcile_scope_journal`, for a plan that never finished:
\* `reverse_steps` puts back the folder the swap replaced. It can be caught
\* half way too: when no folder was there before the swap, it deletes the
\* swapped-in folder entry by entry (`remove_tree`).
RecoveryStartsPuttingFolderBack ==
    /\ pc = "rec_journal"
    /\ plan # "none"
    /\ files # plan
    /\ files # "partial"
    /\ files' = "partial"
    /\ UNCHANGED <<revertedBy, row, shape, plan, pc, job, cur, force, asked, crashes,
                   recovered>>

RecoveryPutsSwappedFolderBack ==
    /\ pc = "rec_journal"
    /\ plan # "none"
    /\ files' = plan
    /\ pc' = "rec_plan_close"
    /\ UNCHANGED <<revertedBy, row, shape, plan, job, cur, force, asked, crashes,
                   recovered>>

\* Then `journal.finish` marks the plan reversed, in its own write.
RecoveryClosesPlan ==
    /\ pc = "rec_plan_close"
    /\ plan' = "none"
    /\ pc' = "rec_journal"
    /\ UNCHANGED <<revertedBy, row, files, shape, job, cur, force, asked, crashes,
                   recovered>>

\* The pass is over. Only a core write session has released claims, so only
\* that counts as recovered; desktop startup does not.
RecoveryEnds ==
    /\ pc = "rec_journal"
    /\ plan = "none"
    /\ recovered' = IF job = "start" THEN recovered ELSE TRUE
    /\ GoTo(IF job = "undo" THEN "core_read" ELSE "idle")
    /\ UNCHANGED <<revertedBy, row, files, shape, plan, cur, force, asked, crashes>>

(***************************************************************************)
(* Core undo.  ops.rs `restore_event_body`.                                *)
(***************************************************************************)

\* A completed claim returns its receipt. Other claims refuse the request.
\* Neither case writes. Drift still requires force. The force branch also
\* covers a verified retry from the previous history. Every saved path must
\* match the recorded change or its backup, even between two file writes.
CoreChecks ==
    /\ pc = "core_read"
    /\ GoTo(IF revertedBy # None \/ (files # "changed" /\ (~force \/ shape \in {"imported_link", "imported_folder"}))
                THEN "idle"
                ELSE IF Broken("core_claim_before_record")
                         THEN "core_claim" ELSE "core_record")
    /\ UNCHANGED <<revertedBy, row, files, shape, plan, cur, force, asked, crashes,
                   recovered>>

\* A verified interrupted Undo can reuse its restore row. It still
\* claims the change before resuming the exchange or saving the choice.
CoreResumesLinkUndo ==
    /\ pc = "core_read"
    /\ \/ shape = "imported_link" /\ files # "changed"
       \/ shape = "imported_folder"
    /\ revertedBy = None
    /\ cur' \in {r \in Attempts : row[r] = "interrupted"}
    /\ GoTo("core_claim")
    /\ UNCHANGED <<revertedBy, row, files, shape, plan, force, asked, crashes, recovered>>

\* `backup_paths` then `record` (history.rs `record` inserts the row as
\* pending, with `target_event` in its payload).
CoreRecordsRestoreRow ==
    /\ pc = "core_record"
    /\ row' = [row EXCEPT ![cur] = "pending"]
    /\ GoTo(IF Broken("core_claim_before_record") THEN "core_write" ELSE "core_claim")
    /\ UNCHANGED <<revertedBy, files, shape, plan, cur, force, asked, crashes, recovered>>

\* `claim_revert`: UPDATE ... SET reverted_by = ? WHERE reverted_by IS NULL.
\* A lost claim finishes the row as failed.
CoreClaims ==
    /\ pc = "core_claim"
    /\ IF revertedBy = None
           THEN /\ revertedBy' = cur
                /\ GoTo(CASE files = "staged" -> "core_exchange_folder"
                          [] files = "exchanged" -> "core_clean_links"
                          [] shape \in {"imported_link", "imported_folder"} /\ files # "changed" -> "core_link_choice"
                          [] Broken("core_claim_before_record") -> "core_record"
                          [] Broken("core_finish_before_mutation") -> "core_finish"
                          [] OTHER -> "core_write")
                /\ UNCHANGED row
           ELSE /\ row' = [row EXCEPT ![cur] = IF @ = "none" THEN @ ELSE "failed"]
                /\ GoTo("idle")
                /\ UNCHANGED revertedBy
    /\ UNCHANGED <<files, shape, plan, cur, force, asked, crashes, recovered>>

\* Where the writer goes once the files are written.
\* (`patch_payload restore_retry` runs just before the write; it changes
\* nothing the rules read, so it has no action here.)
AfterCoreWrite == IF Broken("core_finish_before_mutation") THEN "idle" ELSE "core_finish"

\* A write under a journal plan starts by recording the swap in the plan
\* (fsops.rs `swap`, `record_swap_with_parent`), before it touches the folder.
CoreOpensSwapPlan ==
    /\ \/ pc = "core_write" /\ shape = "journaled_swap"
       \/ pc = "core_owner_returned"
    /\ plan' = files
    /\ pc' = "core_swap"
    /\ UNCHANGED <<revertedBy, row, files, shape, job, cur, force, asked, crashes,
                   recovered>>

\* The original installer may replace the live skill and its agent links.
\* Any partial owner state remains visible if the process dies before the archive is applied.
CoreOwnerChangesFolder ==
    /\ pc = "core_write" /\ shape = "owner_then_swap"
    /\ files' \in {files, "partial"}
    /\ GoTo("core_owner_returned")
    /\ UNCHANGED <<revertedBy, row, shape, plan, cur, force, asked, crashes, recovered>>

CoreRestoresAgentLinks ==
    /\ pc = "core_agent_links"
    /\ files' = "restored"
    /\ GoTo(AfterCoreWrite)
    /\ UNCHANGED <<revertedBy, row, shape, plan, cur, force, asked, crashes, recovered>>

CorePreparesInvocationParent ==
    /\ pc = "core_write" /\ shape = "plain"
    /\ GoTo("core_policy_ready")
    /\ UNCHANGED <<revertedBy, row, files, shape, plan, cur, force, asked, crashes, recovered>>

\* A single write, file removal, folder exchange or the rename into
\* quarantine that redoes an older removal.
CoreWritesAtOnce ==
    /\ \/ pc \in {"core_write", "core_policy_ready"} /\ shape = "plain"
       \/ pc = "core_write" /\ shape = "imported_link"
       \/ pc = "core_swap"
       \/ pc = "core_repair_prepared"
    /\ files' = IF shape \in {"owner_then_swap", "imported_link"} THEN "partial" ELSE "restored"
    /\ GoTo(CASE shape = "imported_link" -> "core_link_choice"
              [] pc = "core_swap" -> "core_plan_done"
              [] pc = "core_repair_prepared" -> "core_repair_receipt"
              [] OTHER -> AfterCoreWrite)
    /\ UNCHANGED <<revertedBy, row, shape, plan, cur, force, asked, crashes, recovered>>

\* restore_shared_folder keeps both names under one parent. A crash can
\* leave the original folder or the restored link live, never a gap.
CoreStagesFolderLink ==
    /\ pc = "core_write" /\ shape = "imported_folder"
    /\ files' = "staged"
    /\ GoTo("core_exchange_folder")
    /\ UNCHANGED <<revertedBy, row, shape, plan, cur, force, asked, crashes, recovered>>

CoreExchangesFolder ==
    /\ pc = "core_exchange_folder"
    /\ files' = "exchanged"
    /\ GoTo("core_clean_links")
    /\ UNCHANGED <<revertedBy, row, shape, plan, cur, force, asked, crashes, recovered>>

\* The displaced folder stays "exchanged" during individual link removals.
\* After removing the folder itself, only the settings remain.
CoreClearsDisplacedLinks ==
    /\ pc = "core_clean_links"
    /\ files' = "partial"
    /\ GoTo("core_link_choice")
    /\ UNCHANGED <<revertedBy, row, shape, plan, cur, force, asked, crashes, recovered>>

\* undo_link sets the active choice. CoreFinishesDone saves the previous
\* history's choice and the finished restore row in one transaction.
CoreSavesLinkChoice ==
    /\ pc = "core_link_choice"
    /\ files' = "restored"
    /\ GoTo(AfterCoreWrite)
    /\ UNCHANGED <<revertedBy, row, shape, plan, cur, force, asked, crashes, recovered>>

\* reconcile_link can reverse an interrupted link write until that choice lands.
RefreshFollowsLinkChoice ==
    /\ Idle /\ shape = "imported_link" /\ files = "partial"
    /\ files' = "changed"
    /\ GoTo("idle")
    /\ UNCHANGED <<revertedBy, row, shape, plan, cur, force, asked, crashes, recovered>>

\* A durable preparation identifies the staged inode before a repair can publish.
CorePreparesRepairPublication ==
    /\ pc = "core_write" /\ shape = "plain"
    /\ GoTo("core_repair_prepared")
    /\ UNCHANGED <<revertedBy, row, files, shape, plan, cur, force, asked, crashes, recovered>>

CoreRecordsRepairPublication ==
    /\ pc = "core_repair_receipt"
    /\ GoTo(AfterCoreWrite)
    /\ UNCHANGED <<revertedBy, row, files, shape, plan, cur, force, asked, crashes, recovered>>

\* Nothing to write: `RemoveIfPresent` finds the path already gone
\* (`Err(_) => Ok(())`), as when an earlier undo removed the folder and was
\* cut off before it was recorded as finished. A retry of a folder restore
\* also skips the swap if the earlier attempt already put that folder back.
CoreFindsFilesAlreadyBack ==
    /\ pc = "core_write"
    /\ shape \in {"plain", "journaled_swap"}
    /\ files = "restored"
    /\ GoTo(AfterCoreWrite)
    /\ UNCHANGED <<revertedBy, row, files, shape, plan, cur, force, asked, crashes, recovered>>

\* The write is under way and the files are neither old nor new, as when
\* `remove_tree_best_effort` has deleted some entries of a folder.
CoreStartsWrite ==
    /\ \/ pc \in {"core_write", "core_policy_ready"} /\ shape = "plain"
       \/ pc = "core_swap"
       \/ pc = "core_repair_prepared"
    /\ files' = "partial"
    /\ pc' = IF pc = "core_swap" THEN "core_swap_rest" ELSE "core_write_rest"
    /\ UNCHANGED <<revertedBy, row, shape, plan, job, cur, force, asked, crashes,
                   recovered>>

CoreEndsWrite ==
    /\ pc \in {"core_write_rest", "core_swap_rest"}
    /\ files' = IF shape = "owner_then_swap" THEN "partial" ELSE "restored"
    /\ GoTo(IF pc = "core_swap_rest" THEN "core_plan_done" ELSE AfterCoreWrite)
    /\ UNCHANGED <<revertedBy, row, shape, plan, cur, force, asked, crashes, recovered>>

\* `restore_write_dir`: the old folder is in quarantine, and
\* `plan.finish(PlanStatus::Done)` closes the plan.
CoreClosesPlan ==
    /\ pc = "core_plan_done"
    /\ plan' = "none"
    /\ GoTo(IF shape = "owner_then_swap" THEN "core_agent_links" ELSE AfterCoreWrite)
    /\ UNCHANGED <<revertedBy, row, files, shape, cur, force, asked, crashes, recovered>>

\* The primary write returns an error (`mutation_result` is Err), or a later
\* path cannot be put back (`unrestored` is not empty). The files stay as
\* the failed write left them, and a swap's plan stays open: for instance
\* the move to quarantine fails after the folders were exchanged.
CoreWriteFails ==
    /\ pc \in {"core_write", "core_policy_ready", "core_write_rest", "core_swap", "core_swap_rest",
              "core_plan_done", "core_owner_returned", "core_agent_links", "core_finish",
              "core_repair_receipt", "core_repair_prepared"}
    /\ ~Broken("core_finish_before_mutation")
    /\ pc' = IF Broken("core_fail_finish_before_release")
                 THEN "core_fail_finish" ELSE "core_fail_release"
    \* Repair can exchange a concurrent edit back before releasing the claim.
    /\ files' \in IF shape = "plain" /\ pc = "core_finish" THEN {files, "changed"} ELSE {files}
    /\ UNCHANGED <<revertedBy, row, shape, plan, job, cur, force, asked, crashes,
                   recovered>>

\* `release_revert`, so the change stays undoable.
CoreReleasesAfterFailure ==
    /\ pc = "core_fail_release"
    /\ revertedBy' = IF revertedBy = cur THEN None ELSE revertedBy
    /\ GoTo(IF Broken("core_fail_finish_before_release") THEN "idle" ELSE "core_fail_finish")
    /\ UNCHANGED <<row, files, shape, plan, cur, force, asked, crashes, recovered>>

\* `finish(Failed)`.
CoreFinishesFailed ==
    /\ pc = "core_fail_finish"
    /\ row' = [row EXCEPT ![cur] = "failed"]
    /\ GoTo(IF Broken("core_fail_finish_before_release") THEN "core_fail_release" ELSE "idle")
    /\ UNCHANGED <<revertedBy, files, shape, plan, cur, force, asked, crashes, recovered>>

\* `finish(Done)`: the undo is complete.
CoreFinishesDone ==
    /\ pc = "core_finish"
    /\ row' = [row EXCEPT ![cur] = "done"]
    /\ GoTo(IF Broken("core_finish_before_mutation") THEN "core_write" ELSE "idle")
    /\ UNCHANGED <<revertedBy, files, shape, plan, cur, force, asked, crashes, recovered>>

(***************************************************************************)
(* The desktop app starts.  lib.rs `recover_at_startup` first looks for a  *)
(* pending row, an interrupted SKILL.md repair (a forward change, outside  *)
(* this model) and an open plan. If there is one, it takes                 *)
(* the lease, then calls `reconcile_event_store_at_startup`                *)
(* (event_store.rs `reconcile_at_startup`: every pending row becomes       *)
(* interrupted) and `reconcile_scope_journal`. So it runs the recovery     *)
(* steps above, without the first: it releases no claim. A start with no   *)
(* pending row and no open plan only removes old backups, so it has no     *)
(* action here.                                                            *)
(***************************************************************************)
DesktopAppStarts ==
    /\ Idle
    /\ \/ \E r \in Attempts : row[r] = "pending"
       \/ plan # "none"
    /\ job' = "start"
    /\ pc' = "rec_flip"
    /\ UNCHANGED <<revertedBy, row, files, shape, plan, cur, force, asked, crashes,
                   recovered>>

(***************************************************************************)
(* The writer dies: a crash, a force quit, a power cut. What it wrote      *)
(* stays. What it held in memory is gone. The lease is free again.         *)
(***************************************************************************)

WriterDies ==
    /\ ~Idle
    /\ crashes < MaxCrashes
    /\ crashes' = crashes + 1
    /\ pc' = "idle"
    /\ job' = "none"
    /\ cur' = None
    /\ force' = FALSE
    /\ recovered' = FALSE
    /\ UNCHANGED <<revertedBy, row, files, shape, plan, asked>>

Next ==
    \/ YouAskCoreToUndo
    \/ AnotherWriteStarts
    \/ RecoveryReleasesClaim
    \/ RecoveryMarksRowInterrupted
    \/ RecoveryDoneWithRows
    \/ RecoveryStartsPuttingFolderBack
    \/ RecoveryPutsSwappedFolderBack
    \/ RecoveryClosesPlan
    \/ RecoveryEnds
    \/ CoreChecks
    \/ CoreResumesLinkUndo
    \/ CoreStagesFolderLink
    \/ CoreExchangesFolder
    \/ CoreClearsDisplacedLinks
    \/ CoreSavesLinkChoice
    \/ RefreshFollowsLinkChoice
    \/ CoreRecordsRestoreRow
    \/ CoreClaims
    \/ CoreOwnerChangesFolder
    \/ CoreRestoresAgentLinks
    \/ CoreOpensSwapPlan
    \/ CorePreparesInvocationParent
    \/ CoreWritesAtOnce
    \/ CoreRecordsRepairPublication
    \/ CorePreparesRepairPublication
    \/ CoreFindsFilesAlreadyBack
    \/ CoreStartsWrite
    \/ CoreEndsWrite
    \/ CoreClosesPlan
    \/ CoreWriteFails
    \/ CoreReleasesAfterFailure
    \/ CoreFinishesFailed
    \/ CoreFinishesDone
    \/ DesktopAppStarts
    \/ WriterDies

Spec == Init /\ [][Next]_vars

(***************************************************************************)
(* The rules.                                                              *)
(***************************************************************************)

\* Once no write is running and the next write has done its recovery, a
\* change is shown as undone only if an undo of it finished.
\* Otherwise the change can never be undone: Activity offers no Undo, and
\* the CLI answers "this event was already reverted".
NoStrandedUndo ==
    (Idle /\ recovered) =>
        (revertedBy = None \/ row[revertedBy] = "done")

\* An undo is recorded as finished only when the files are back as they
\* were before the change, and no step of an undo or of recovery moves them
\* afterwards. The undo need not have written them itself: a retry finishes
\* with no write when an earlier attempt already put them back. The model
\* does not look inside the files: whether a write reproduces the old tree
\* byte for byte is not checked here.
UndoneMeansFilesBack ==
    \A r \in Attempts : row[r] = "done" => files = "restored"

\* A finished undo keeps its claim: the change stays shown as undone, so it
\* cannot be undone a second time.
FinishedUndoKeepsClaim ==
    \A r \in Attempts : row[r] = "done" => revertedBy = r

(***************************************************************************)
(* For the chart configs only. A recovery pass that starts when nothing is *)
(* left to recover changes nothing, so the chart leaves it out. The check  *)
(* configs do not use this.                                                *)
(***************************************************************************)
ChartLeavesOutIdleRecovery == ~(job = "write" /\ recovered)

\* For the chart config only: the chart shows one way of writing the files.
\* It also leaves out the half-way state of a write, and, to fit the chart,
\* the desktop app starting (its steps are the next write's, minus the
\* release).
ChartOfFolderSwap == shape = "journaled_swap" /\ files # "partial" /\ job # "start"

=============================================================================
