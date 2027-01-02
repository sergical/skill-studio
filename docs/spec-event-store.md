# Spec: Event store, restore, and per-harness materialize

Status: agreed 2026-08-31, revised same day after adversarial review
(crash-recovery protocol, recoverable forced restore, persistent
materialized-root reconciliation). Implements the "every destructive
change is recorded and recoverable" decision plus per-harness disable for
shared-folder skills.

Revised 2026-12-04 to match the code: the core owns the store
(`crates/skill-studio-host/src/history.rs`, `crates/skill-studio-core/src/events.rs`),
and the desktop, CLI and MCP share it. The design text below keeps the
original reasoning; where it and the code differ, the code and the notes
marked "Now" win.

## Goals

1. Every mutating operation Skill Studio performs is recorded in an
   append-only event log.
2. Any bytes a mutation destroys or overwrites (moved-aside folders,
   removed symlinks, rewritten SKILL.md frontmatter) are backed up before
   the mutation runs and can be restored from the UI.
3. A shared-folder skill can be disabled per harness by removing just that
   harness's link (materialize), and re-enabled by restoring it.
4. A crash at any point leaves the system in a state the app can
   recognize and report at next startup; no mutation path deletes the
   only copy of anything before its replacement exists.

Non-goals: no shadow git repo (opencode-style) — our events are coarse,
occasional folder/symlink operations, not continuous file diffing. No sync,
no multi-machine history.

## Storage

- SQLite via `rusqlite` (feature `bundled`, WAL mode).
- DB path: `<data_root>/history/events.sqlite3`, where `<data_root>` is
  `$XDG_DATA_HOME/skill-studio` or `~/.local/share/skill-studio` for the
  desktop, CLI and MCP alike. NOT in `~/.agents` — the app's only owned file
  there stays `skill-studio.json`. The desktop's older
  `<app_data_dir>/events.sqlite3` is copied in once and renamed
  `events.sqlite3.migrated`.
- Backups: `<data_root>/history/backups/<event-id>/` containing the preserved
  bytes plus `manifest.json` mapping original absolute paths to relative
  paths inside the backup dir. The manifest also records a content
  fingerprint (SHA-256 over a stable walk: relative path, symlink target
  or file bytes) per top-level backed-up path.

### Schema

```sql
CREATE TABLE events (
  id          TEXT PRIMARY KEY,       -- ULID, sortable by time
  ts          TEXT NOT NULL,          -- ISO 8601 UTC
  kind        TEXT NOT NULL,
  skill       TEXT NOT NULL,
  harness     TEXT,                   -- AgentId label when harness-scoped
  scope       TEXT,                   -- 'global' | 'project'
  project_path TEXT,
  payload     TEXT NOT NULL,          -- JSON: kind-specific forward data
  inverse     TEXT,                   -- JSON: how to undo; NULL = not restorable
  backup_dir  TEXT,                   -- relative backup dir when bytes were preserved
  status      TEXT NOT NULL,          -- 'pending' | 'done' | 'failed' | 'interrupted'
  reverted_by TEXT REFERENCES events(id),
  restorable  INTEGER NOT NULL DEFAULT 1
);
CREATE INDEX idx_events_skill ON events(skill, ts DESC);
CREATE INDEX idx_events_ts ON events(ts);
CREATE INDEX idx_events_reverted_by ON events(reverted_by)
  WHERE reverted_by IS NOT NULL;

-- Which path each backup protects, for retention.
CREATE TABLE backup_targets (
  event_id TEXT PRIMARY KEY,
  target   TEXT NOT NULL
);
-- Backups retention deleted; their events can no longer be undone.
CREATE TABLE expired_backups (
  event_id   TEXT PRIMARY KEY,
  backup_dir TEXT NOT NULL,
  target     TEXT NOT NULL
);

-- Agent folders whose link choices have been imported from an older history.
CREATE TABLE imported_link_roots (
  source    TEXT NOT NULL,
  root_path TEXT NOT NULL,
  PRIMARY KEY (source, root_path)
);

-- Desired state for harness roots Skill Studio has converted to
-- per-skill links (see Materialize). Source of truth for reconciliation;
-- the filesystem is a projection of it.
CREATE TABLE materialized_roots (
  root_path   TEXT PRIMARY KEY,       -- absolute path of the harness skills dir
  harness     TEXT NOT NULL,
  shared_root TEXT NOT NULL,          -- absolute path of the shared root it mirrors
  created_by  TEXT REFERENCES events(id)
);
CREATE TABLE materialized_disabled (
  root_path   TEXT NOT NULL REFERENCES materialized_roots(root_path),
  skill       TEXT NOT NULL,          -- skill dir name deliberately unlinked
  PRIMARY KEY (root_path, skill)
);
```

### Event kinds

30 kinds: `install`, `remove`, `update`, `park`, `unpark`, `harness_disable`,
`harness_enable`, `move_aside_disable`, `move_aside_restore`,
`invocation_change`, `listing_setting_change`, `mcp_server_change`,
`agent_switch_off`, `agent_switch_on`, `review_date_change`, `fork`,
`unlink_harness` (materialize-disable), `relink_harness`,
`explode_shared_dir`, `materialize_then_disable`,
`reconcile_remove_stale_link`, `reconcile_add_link`, `repair_remove_link`,
`repair_relink_link`,
`make_independent_copy`, `repair_skill_frontmatter`, `restore` (the undo
of another event, `payload.target_event`), `quarantine_prune` (Remove's
quarantine cleanup), `split` (one copy per chosen agent) and
`recovery_plan_dropped` (a stuck recovery plan given up). The typed view is
`skill_studio_core::events::EventKind`; an unknown literal loads as not
restorable.

## Write path (Rust)

Now: the `HistoryStore` port (`crates/skill-studio-core/src/ports.rs`) and its
SQLite adapter (`crates/skill-studio-host/src/history.rs`). A
`MutationSession` holds the write lease while it records, backs up and
finishes. The original desktop module sketch was:

```rust
pub fn allocate_id() -> EventId                              // ULID, no DB access
pub fn backup_paths(app_data, id, paths: &[PathBuf]) -> Result<BackupManifest>
pub fn record(conn, id, draft: EventDraft) -> Result<()>     // status='pending'
pub fn finish(conn, id, status: Done|Failed) -> Result<()>
pub fn list(conn, filter) -> Result<Vec<EventRow>>
pub fn restore(conn, app_data, id, force: bool) -> Result<EventId>
pub fn reconcile_at_startup(conn, app_data) -> Result<Vec<EventRow>> // pending -> interrupted
```

Every mutating command wraps its work in these durable phases, in order:

1. `allocate_id()` — the operation ID exists before anything touches disk,
   so the backup dir and the row always agree.
2. `backup_paths(id, ...)` for anything about to be destroyed or
   rewritten. The manifest (with fingerprints) is written and fsynced
   before phase 3; a backup dir with no event row is garbage-collectable.
3. `record(id, pending)` — the row carries pre-mutation fingerprints in
   `inverse`, so recovery can tell which side of the mutation the
   filesystem is on.
4. Perform the mutation. Filesystem changes are staged so no step deletes
   the only copy of anything: replacements are created (and verified)
   before their source is removed; directory moves use `rename` (atomic
   on the same filesystem); multi-step sequences order create-then-delete.
5. `finish(done)` on success; `finish(failed)` on error (backup kept for
   manual recovery, row visible as failed).

### Crash recovery

- `reconcile_at_startup` runs before the first scan: every `pending` row
  is flipped to `interrupted` (a crash is the only way a pending row
  survives a restart — commands are synchronous within one process).
- An `interrupted` row keeps its backup and renders in History with a
  warning and a Restore button; restore uses the recorded fingerprints to
  determine whether the mutation completed, partially applied, or never
  ran, and either re-applies the inverse or reports that the filesystem
  already matches the pre-event state.
- Duplicate/concurrent restores are prevented by a transactional claim:
  `UPDATE events SET reverted_by = ?new WHERE id = ?target AND
  reverted_by IS NULL`; zero rows updated means another restore already
  claimed it, and the new restore aborts before touching the filesystem.
  (The shared write lease serializes writers across the desktop, CLI and
  MCP; the claim guards against crashed half-restores.)
- Now: below the event rows, some file steps run inside a journal plan
  (`crates/skill-studio-core/src/journal.rs`): the folder swap of a native
  Copy install or update, invocation settings, listing budget edits, and
  Undo's folder swap. Steps that `npx skills` or dotagents run, the links an
  install creates, and Undo removing a path or writing back one file run
  under the write lease without a plan. A plan is fsynced before its first step; after a crash, recovery reverses the steps that landed. While
  a plan cannot be recovered, writes refuse with `recovery_pending`;
  `recovery list` and `recovery drop` show and give up the plan, and the
  drop records a `recovery_plan_dropped` event.

### Restore

`restore(id, force)` dispatches on `kind` and applies the `inverse` op
(recreate symlink, move backup bytes back, rewrite frontmatter from
backup). Ordering per restore (`restore_event_body` in
`crates/skill-studio-core/src/ops.rs`):

1. Check the target can be undone: its backup has not expired, it
   completed, and it is not already undone.
2. Drift guard: compare the current content fingerprint of the target
   paths against the fingerprint recorded in the original event's
   `inverse`. On mismatch, refuse with a message naming the drifted path
   — unless `force`.
3. `allocate_id()` for the restore event and **back up whatever the
   restore is about to displace**. This gives every restore a valid
   inverse, so restore-of-restore is legal and `force` never destroys the
   only copy of anything: the displaced (drifted) state lands in the
   restore event's own backup and can be restored back from History.
4. Record the `restore` event as `pending`.
5. Claim the target event (compare-and-set above), last of the steps that
   change nothing on disk, so a refusal before it leaves no claim.
6. Apply the inverse (create-before-delete, same staging rules), then
   `finish(done)`.

The model checker in `.agents/skills/verify-undo` checks this order.

A repeat of a completed Undo returns its original receipt while that Undo is still in effect. A pending claim goes through normal recovery before the next write.

An event that did not complete (`failed`, `interrupted` or `pending`) and
recorded nothing a restore can apply reports `NotCompleted` and cannot be
undone.

### What one Undo reverses

Every row names the command that recorded it in `payload.command`: one CLI
command, one MCP call, or one request of the app. `WriteHold` opens history
for writing and sets it, so a new kind of change has nothing to do for it.
The code is no row's ID. A command with one change prints the ID of that
change, a command with several prints its own code, and `undo` takes both.
`undo` without a code takes the command of the newest change.

`undo_whole` picks the rows of a command that Undo reverses, newest first. It
leaves out rows that Skill Studio adds on its own, the park that is part of a
turn-off, changes that did not happen, and an Undo that has no Redo.

`payload.batch` is older and narrower: the rows of one park, unpark, remove or
undo of several skills share it, and the ID of any of them makes `undo` take all. Rows
without `payload.command` are from an older version: there `undo` without a
code reverses the newest change, with the rest of its batch.

### Backup expiry

Each changed path keeps the backups of its newest 20 finished changes
(done or failed), and every backup younger than 30 days
(`crates/skill-studio-core/src/backup_retention.rs`). Retention never removes
a backup an Undo or a recovery still needs. An expired backup's folder waits
in `expired_backups` until it is deleted, its event's payload gets
`backup_expired`, and Undo refuses with `backup_expired` ("Backup expired.
Undo is not available.").

## IPC

- `list_skill_events(limit, skill?) -> ActivityPage (events, older_folder, older_unreadable)`
- `restore_skill_event(event_id, force: bool) -> Result<(), String>`
  Snapshot rebuild is triggered after restore like any mutation.

Now: both commands run in the core
(`apps/desktop/src-tauri/src/skills/event_commands.rs`). `list_skill_events`
reads rows through the core history store. When the Mac app picks up
`XDG_DATA_HOME` from the login shell, it also lists changes from the previous
default history in place. Current IDs win before filtering and paging.
If the earlier database cannot be read, Activity names its folder and keeps
the current rows. It offers Undo on current rows only when the
core's `restore_capability` is `Yes` and the row does not change an agent's
own settings. The core reads backups from the desktop's `backups` folder
as well as the database's own history folder.

For the previous default history, Activity can undo and redo a completed
single-file frontmatter repair. Each reversal must name the same skill and
file as the original repair. For review dates, Undo and Redo check the saved
value for that skill and change only its entry in the current dates file.
An empty date is an explicit value. A retry after the write must match both
the restored date and the attempt ID saved with it.

A global folder such as `~/.agents` or `~/.claude` can be a link into a
dotfiles folder. A record may name the path through the link or the real
folder behind it. Both count as the original place while every link on the way
there is older than the recorded change: the file system sets a link's status
change time when the link is made, and no program can set it back. A link made
or replaced after the change could lead to another copy, so older changes
through it stay read-only.

A manual or automatic change, a Park or Unpark, a Split, an Add, an update, a
removal and turning a skill off for one agent can belong to a project. The
record names the project, and the app must still find it: a project that moved
or is no longer known has no folders to check the record against, so its
changes stay read-only.

An invocation change can name the skill file, its Codex policy or both.
The saved deployment ID must match a known copy, even in older global
records that have no separate scope field. Undo and Redo check every
recorded file and its backup before writing any of them. On retry each
file must match either the recorded change or the bytes already restored.
Redo uses the first attempt’s backup.

A global listing limit needs the same editable personal settings file and
the original pair of file hashes. A first save records that the file was
absent. Undo removes it only if unchanged and Redo recreates it privately.
A later save to either Claude limit counts as a change to their shared file.

A broken link repair saves the literal link and both fingerprints.
Activity can reverse removal or repointing in either direction when the
agent folder and both targets belong to known global skill folders.
The old target must still be missing and a replacement must still hold
the same named skill. A converted folder can also have a separate set
of active link choices, so its older repairs stay read-only.

An older change to one agent link in a converted global folder needs
the original conversion and its imported settings. Both histories must
agree on the choice and the saved link must name the same shared skill.
Undo changes the link, saves the active choice, then saves the older
choice and the finished Undo together. If the app quits between steps,
refresh follows the active choice. Retry can finish the matching attempt
when its link is already in place. A later user change still blocks Undo.

For a whole-folder conversion, both histories must allow every skill
back and the converted folder must mirror the shared folder. Undo stages
the original link beside the folder and exchanges them in one step.
It checks the displaced links before removing them. The active history
stops maintaining that folder first. The original history removes its
folder settings and finishes Undo together. Retry verifies both names
against the recorded attempt. To reverse this Undo, run Convert again.

An ordinary Park or Unpark records the opposite move in the same
history. It moves the live copy with its edits. The original folder,
parked slot, origin note and agent links must agree with the move.
A later completed move in either history spends the older action even if
the copy returns to the same folder. If the opposite move in the original
history stopped before changing anything, a retry still needs the intact
folder, note and links. A park that belongs to an agent turn-off has no
separate Undo.

Activity can also undo and redo a removal or update, global or in a project
the app still finds, with known skill folders and a saved skills.sh lock entry or Skill Studio
copy record. A Universal update needs both versions of the entry, the shared
folder and every agent copy it replaced. A folder that became a link stays
read-only in both directions because Redo cannot restore a link from a
folder backup.

An ordinary Split can return the shared folder and its original links
while each registered copy still matches the split. Undo moves the copies
whole into quarantine before recreating the links. Redo uses the copies
saved by Undo and checks the literal targets before removing any links.
On retry, only unfinished moves and writes run again. The first backup
still covers all copies.

A turn-off that version 0.5.6 or older wrote can be a Split that also parked
that agent's copy, in one entry. Undo also moves the parked copy into quarantine and removes its origin note, and Redo writes
both back. The agent's own slot must be empty and the parked copy unchanged.

An update to split copies records the agent folders it changed. Each needs
a verified backup and both versions of its registration for the same skill,
agent and source. Undo and Redo leave skipped copies alone. They change the
source's folder hash only when the update recorded both lock entries.

An older skills.sh Add can be undone when the folder and agent links
started empty and the change recorded both sides of the lock entry. A local
pack can record an empty slot on both sides. Each link fingerprint must
match the exact relative or absolute target for this skill. An Add also saved
which agents to offer next time, without the value it wrote. Undo and Redo
leave that choice alone.
An earlier Undo that stored a link as a file backup has no usable Redo,
just as in ordinary Activity.

Older removals saved only the global lock entry. Restore expects its slot
to be empty and records the row for Redo. Undo of an Add and Redo of a
removal move each folder whole into the usual quarantine so an interruption
cannot leave half a folder.
A fresh installer run, fork ownership or unverified config files need
information the old history cannot verify, so those rows stay read-only.

The app resolves the event ID itself, locks both history folders in host order,
then takes the active and previous write leases in that order. A later active
change to the skill blocks Restore, including a sibling update with identical
bytes. A failed operation that recorded a complete rollback leaves no change.
In the previous history a change and its completed reversal cancel out.
The core checks both histories before recovering unfinished claims. Force is
unavailable. A retry checks each folder, link and saved entry against the
states before and after the interrupted write and keeps the first attempt's
backup for Redo. The original database keeps the claim, backup and outcome.
Restore skips retention and link maintenance in the inactive folder.
New actions continue to use the active database.

Rows that no released build undoes list without Undo:

- `distribute_from_shared`, `move_aside_disable` and `move_aside_restore`
  rows with a `move_back` or `undistribute_from_shared` inverse were written
  only by desktop builds from before the first release (v0.1.0-rc.1). Their
  writers were removed before it shipped, so no user's history has them.
  The core does not parse `distribute_from_shared` (it shows as an unknown
  kind) and gives the move-aside kinds no Undo. A folder a move-aside row
  moved comes back through Restore (`ops_restore_moved`), which records its
  own `move_aside_restore` row with no inverse.

## UI

- Activity view gains a History section: one row per event (kind icon,
  skill name, harness, relative time, status), a Restore button on
  restorable rows, confirm dialog naming exactly what will be put back.
- Failed and interrupted events render with the error styling and keep
  their backup link (Reveal in Finder). Interrupted rows say the app was
  quit mid-operation.
- A drift-guard refusal surfaces as a dialog offering force-restore, and
  states that the current (drifted) content will itself be backed up and
  restorable.

## Materialize: per-harness disable for shared skills

Owner: the core (`crates/skill-studio-core/src/ops_materialize.rs`). The
desktop's Convert, Convert and turn off, and Repair this location commands
call `convert_root`, `convert_root_then_turn_off` and `repair_link`. Undo of
the link rows (`recreate_symlink` and `remove_symlink` inverses, from any
release) runs in the core `restore_event`, so the CLI and MCP undo them
too. With `force`, Undo replaces only a link, never a real file or folder.
Undo of a conversion has no Redo: run Convert again. The converted-folder
records below are read and written through the `HistoryStore` port. Every
core write first finishes or rolls back an interrupted conversion, and
desktop startup runs the same recovery. An interrupted link row is settled
by the disk: an unchanged link marks it failed, anything else marks it done
and undoable. Relink stages the new link beside the broken one and renames
it into place, so the skill is never missing.

Case A — harness links to the shared root per skill (own symlink):

- Disable = `unlink_harness`: record symlink target in `inverse`, delete
  the symlink. Enable = `relink_harness` or restore of the event.

Case B — harness symlinks its whole skills dir at `~/.agents/skills`
(per-skill unlink impossible):

- One-time `explode_shared_dir`: replace the whole-dir symlink with a real
  directory containing one per-skill symlink for every skill in the shared
  root (backup = record of the dir-level link). The new directory is built
  complete at a temp path in the same parent and swapped in with `rename`
  after the original link is removed (link removal + rename, ordered so a
  crash leaves either the original link or the finished directory plus a
  recorded event).
- The conversion registers the root in `materialized_roots`. From then on
  Case A applies to that root, and per-skill unlinks are additionally
  recorded in `materialized_disabled` — the persistent record that a
  missing link means "deliberately disabled", not "never existed".
- The Locations card explains this before doing it ("Claude Code links the
  whole folder — Skill Studio will convert it to per-skill links first").

### Reconciliation

When the Mac app first learns a different data folder from the login shell,
it copies the previous default history's split folders and their off lists
before the first refresh. Only an agent folder and its matching shared folder
in the current scope qualify. A folder already in the active database keeps
all its settings. The same transaction records the source and agent
folder in `imported_link_roots`, so a later enable or removal survives a
restart. A project unavailable at launch has no entry until a later start
finds it again.
Only the active history maintains links. The earlier events and backups stay
in place, and the new folder records have no local conversion event.

The filesystem under a materialized root is a projection of
`materialized_roots` + `materialized_disabled` + the shared root's
current contents. The reconcile pass
(`ops_materialize::reconcile_converted_roots`) runs:

- at the start of every core write that scans (`MutationSession::begin` /
  `begin_for`), before that write reads the disk, so a CLI, MCP or desktop
  command that already holds the write lock sees a skill installed into the
  shared folder by another tool. `begin_without_scan` leaves this to
  `finish` so a desktop refresh does not walk converted folders twice. A
  read-only scan does not write. A folder the start pass cannot update is
  named in the operation's warnings even when the write later fails,
- when every core write commits (`MutationSession::finish`), so each
  install, remove, update, park, unpark and undo from the CLI, MCP or
  desktop leaves converted folders in step with what that write changed,
- before each desktop rescan (`ops_materialize::reconcile`, which plans
  each converted folder read only and takes the write lease only when a
  link is missing or dead): this covers startup and a change the file
  watcher sees, such as an `npx skills add` run outside Skill Studio.

A folder the pass cannot update does not fail the write. The operation's
answer includes a warning that names that folder.

Reconcile creates a per-skill link for every shared-root skill (a folder
with a `SKILL.md`, not hidden) not listed in `materialized_disabled`, and
removes each link into the shared root, named like the skill it points
to, that is dead or whose skill is listed in `materialized_disabled` (an
`npx skills update` run outside Skill Studio links a skill into every agent
folder). It never touches non-symlink entries (a real folder a user dropped
in stays theirs), a link that leads anywhere but the shared root, or a link
under another name. A root that is no longer
a folder, sits outside the runtime's scope, or whose shared root is missing
is skipped whole. This is what keeps a skill installed _after_
materialization visible to the materialized harness.

Each change records a `reconcile_add_link` or `reconcile_remove_stale_link`
row before it writes. Neither row has an undo: the pass only follows the
shared root, so undoing the install or removal that changed it reverses the
link too, and turning a skill off for one agent is its own action. An undo
handle on these rows would be the newest one after every install, and an
agent asked to undo the last change would undo the link instead.

Un-materializing (restore of `explode_shared_dir`) refuses while
`materialized_disabled` has entries for the root, naming them — the
whole-dir link cannot represent per-skill disables. It also refuses while an
independent copy lives in the root, or while the root holds a link that the
shared folder does not have (the whole-dir link would drop it). `force`
does not bypass any of these. Links the pass added or removed since the
conversion do not count as a change to the folder: while it holds only
links written to the shared skill of the same name, the conversion undoes
without `force`. Undo of
`unlink_harness` puts the link back and clears its `materialized_disabled`
entry, so the conversion can then be undone.

## Make independent copy

Owner: the core (`crates/skill-studio-core/src/ops_independent_copy.rs`).
The desktop's Make independent copy command calls `make_independent_copy`,
which replaces one agent's link to a shared skill with a real copy at the
same path. A whole-folder link is first converted (Case B above) under the
conversion id the row reserves in `materialize_event_id`.

- The `make_independent_copy` row is recorded before the first write. The
  copy is built at `.skill-studio-independent-<id>` beside the link and
  must fingerprint the same as its source. Then the link is renamed to
  `.skill-studio-linked-<id>`, the copy renamed into place, the `copies`
  entry written to `skill-studio.json`, and the saved link removed before
  the row is done. A copy that fails puts the link back and marks its row
  `rolled_back`, so Activity offers no Undo for it. The inverse is
  `recreate_symlink` with the copy's fingerprint as `post_fingerprint`.
- Undo runs in the core `restore_event` for the desktop, CLI and MCP. It
  refuses while the copy differs from that fingerprint, and `force` never
  bypasses it, so Undo never deletes local edits. It refuses while the
  shared skill the link led to is gone, so Undo never replaces the only
  copy with a broken link. It refuses unless the agent folder is still the
  real folder the copy was made in (path, device and inode). The `restore`
  row repeats the copy's paths and names
  `.skill-studio-restore-<restore id>`, where the link is staged. The copy
  is renamed aside to `.skill-studio-undone-<restore id>`, the link renamed
  into place without replacing anything, and only then the copy deleted.
  Undo has no Redo: make the copy again.
- Every core write and desktop startup finish or roll back an interrupted
  copy after interrupted conversions: a copy in place with the link saved
  aside, or already recorded in `copies`, is kept and its ownership
  recorded; otherwise the link comes back,
  and a conversion made for the copy is undone unless its folder changed
  since. An interrupted Undo is resumed: recovery releases its claim like
  any other, then this pass claims again and finishes only after the link
  is back and the copy moved aside is deleted, or gives the claim back. Rows older desktops wrote use the same
  payload keys and recover and undo the same way.
- The copy holds only the skill folder. A file #908's frontmatter repair
  kept beside the skill folder is never inside it.

### Frontend model

The deployment DTO gains `shared_via_whole_dir_link: bool` (backend
detects a deployment whose skills root is itself a symlink resolving into
the shared root). The Locations card uses it:

- The Enabled switch on such a deployment opens the explode/materialize
  confirmation, then performs the unlink. (The old `set_deployment_enabled`
  command is gone.)
- Until the user confirms conversion, the switch is shown in its enabled
  state with the explanation available; it never fires a doomed backend
  call.

## Self-test plan

Rust (`cargo test`, colocated `#[cfg(test)]`, ALWAYS temp dirs / temp HOME
— never the real `~/.agents`, `~/.claude`, `~/.codex`, `~/.cursor`,
`~/.config/opencode`):

1. record → list roundtrip preserves all fields; ULIDs sort by insertion.
2. backup_paths + restore of a removed skill folder: byte-identical tree
   (fingerprint compare).
3. unlink_harness then restore recreates the symlink with the same target.
4. explode_shared_dir converts a whole-dir symlink to per-skill links and
   its restore puts the dir-level symlink back; restore refuses while a
   materialized_disabled entry exists.
5. Restore of an already-reverted event fails at the claim.
   Restore-of-restore succeeds and round-trips the state.
6. A mutation error leaves the event `failed`, never `done`, and keeps
   the backup. A row left `pending` is flipped to `interrupted` by
   `reconcile_at_startup`.
7. Drift guard: restore refuses when the current fingerprint differs from
   the recorded one; `force` proceeds AND the drifted bytes land in the
   restore event's backup, restorable back.
8. Reconcile (`crates/skill-studio-core/tests/materialize.rs`): after
   materialization, installing a new skill into the shared root creates its
   link; a `materialized_disabled` entry keeps its link absent; a
   user-created real dir in the root is left untouched; a skill deleted
   from the shared root loses its dead link.

Frontend: `pnpm run check` (typecheck + lint + fmt + clippy + cargo test)
is the acceptance gate. Manual smoke in the debug bundle: disable a
harness link from an expanded shared group, see the History row, restore
it, confirm the symlink is back.

### Recovery files for frontmatter repair

Repair, Undo and Redo keep the file they replace next to the skill folder, not
inside it, as `.skill-studio-recovery-<skill folder>-<event hash>`. When
`SKILL.md` links to a file outside the skill folder, the recovery file sits
beside that linked file, or beside the outermost skill folder that holds the
linked file. Activity records the folder, which must be inside the
home or a project. Root readers skip dot-prefixed entries, and copies, forks,
hashes and installs of the skill never include it. Undo of a CLI or MCP repair
recorded before this change uses the same exchange when its path is still the
physical file. The original editor can keep saving through its open
file handle after the window shows a newer version. Close that editor before
inspecting, moving or deleting its recovery file. Activity keeps its separate
backup for Undo. Interrupted rollback of a journaled file write likewise retains
the displaced file at the top of the write's root folder as
`.skill-studio-rollback-<plan hash>-<step>`, both for a new file and for one it
replaced; invocation edits use the folder above the skill as that root.
When the desktop starts it names every kept file that holds a save made through
such a handle (`ops_recovery::kept_editor_saves`): a recovery file whose bytes
are neither side of its change, and a rollback file that holds neither the
rolled-back write nor part of its backup. The notice comes back on each start
until the file is moved.

Recovery settles each pending repair on its own. A missing folder, an
unreadable file or a preserved editor save leaves that row interrupted and never
blocks other changes. A repair whose staged file never reached the live name is
marked as having nothing to undo, so Activity offers no Undo even when an editor
saved the same text. A row with no record of its staged file never reached the
live name, whatever its recovery path holds. Undo of a change whose recovery file holds a later editor
save refuses and names that file. A forced retry that would reuse an earlier
attempt's backup refuses the same way when that attempt's recovery file holds
a later save.
