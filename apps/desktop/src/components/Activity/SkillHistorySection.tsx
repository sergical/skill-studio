// ============================================================================
// SkillHistorySection - Activity view's History list: one row per event
// store entry (docs/spec-event-store.md), with restore, drift-guard
// force-restore, and "Reveal in Finder" for backed-up events.
// ============================================================================

import { useId, useState } from "react";
import { ask } from "../../lib/confirm-dialog";
import {
  Archive,
  ArchiveRestore,
  CalendarDays,
  FolderOpen,
  FolderSymlink,
  History as HistoryIcon,
  Link2,
  Link2Off,
  RotateCcw,
  Undo2,
  Download,
  Trash2,
  RefreshCw,
  GitFork,
  SlidersHorizontal,
  FilePenLine,
  GitBranch,
} from "lucide-react";
import { Button } from "@skill-studio/ui";
import { ClippedTooltip } from "../ui/RichTooltip";
import { TooltipControl } from "../ui/TooltipControl";
import { agentDisplayName, formatRelativeTime, homeRelativePath } from "@skill-studio/lib";
import type { SkillEvent, Toast } from "@skill-studio/lib";
import { useWindowEvent } from "../../hooks/useWindowEvent";
import { useLoad } from "../../hooks/useLoad";
import { useAppStore } from "../../store/appStore";
import {
  canRestoreSkillEvent,
  eventLabel,
  kindLabel,
  shouldOfferForceRestore,
  restoreUnavailableReason,
} from "./skill-history-restore-policy";
import { PageSection } from "../Shell/PageSection";
import { undoneSwitchToast } from "../SkillDetail/skill-agent-off-model";
import { CappedList } from "./ActivityParts";

/** Kinds whose label already says which agent changed. */
const KINDS_THAT_NAME_THEIR_AGENT = new Set(["split", "agent_switch_off", "agent_switch_on"]);

/** Icon per event kind - see the Materialize section of spec-event-store.md for what each kind does. */
function iconForKind(kind: string, className: string) {
  const props = { size: 14, className: `shrink-0 ${className}` };
  switch (kind) {
    case "install":
      return <Download {...props} />;
    case "remove":
    case "quarantine_prune":
    case "recovery_plan_dropped":
      return <Trash2 {...props} />;
    case "review_date_change":
      return <CalendarDays {...props} />;
    case "update":
      return <RefreshCw {...props} />;
    case "fork":
      return <GitFork {...props} />;
    case "listing_setting_change":
    case "mcp_server_change":
    case "invocation_change":
    case "agent_switch_off":
    case "agent_switch_on":
      return <SlidersHorizontal {...props} />;
    case "repair_skill_frontmatter":
      return <FilePenLine {...props} />;
    case "split":
      return <GitBranch {...props} />;
    case "restore":
      return <Undo2 {...props} />;
    case "unlink_harness":
    case "materialize_then_disable":
    case "reconcile_remove_stale_link":
    case "repair_remove_link":
    case "harness_disable":
      return <Link2Off {...props} />;
    case "relink_harness":
    case "reconcile_add_link":
    case "repair_relink_link":
    case "harness_enable":
      return <Link2 {...props} />;
    case "explode_shared_dir":
    case "distribute_from_shared":
    case "make_independent_copy":
      return <FolderSymlink {...props} />;
    case "park":
    case "move_aside_disable":
      return <Archive {...props} />;
    case "unpark":
    case "move_aside_restore":
      return <ArchiveRestore {...props} />;
    default:
      return <HistoryIcon {...props} />;
  }
}

/** What a restore's confirm dialog names as "what will be put back" - the inverse of the event's own kind. */
function restoreDescription(event: SkillEvent): string {
  const agent = event.harness ? agentDisplayName(event.harness) : null;
  const skillPart = event.skill ? `${event.skill}` : (agent ?? "this item");
  if (event.kind === "install" && event.method === "unfork")
    return `Restore the editable fork of ${skillPart}`;
  switch (event.kind) {
    case "unlink_harness":
      return `Restore ${skillPart}'s link for ${agent ?? "its agent"}`;
    case "explode_shared_dir":
      return `Restore ${agent ?? "the agent"}'s whole-folder link`;
    case "distribute_from_shared":
      return `Move ${skillPart} back into the Universal folder and remove the per-agent copies`;
    case "make_independent_copy":
      return `Restore ${skillPart}'s exact Universal link`;
    case "move_aside_disable":
      return `Restore ${skillPart} to its original location`;
    default:
      return `Undo "${kindLabel(event.kind)}" for ${skillPart}`;
  }
}

/** What the notice says after a change in the history was undone. */
function undoneToast(event: SkillEvent): Omit<Toast, "id"> {
  const agent = event.harness ? agentDisplayName(event.harness) : null;
  return {
    type: "success",
    title: event.skill ? `Undone for ${event.skill}` : "Undone",
    message: `${event.skill ? "It is" : "All is"} as it was before “${eventLabel(event, agent)}”.`,
  };
}

/** Owns the confirm-restore / force-restore-on-conflict flow for one event row. */
function useRestoreEvent(event: SkillEvent, onRestored: () => void) {
  const addToast = useAppStore((state) => state.addToast);
  const restoreSkillEvent = useAppStore((state) => state.restoreSkillEvent);
  const [isRestoring, setIsRestoring] = useState(false);

  const runRestore = async (force: boolean) => {
    setIsRestoring(true);
    try {
      const { already_restored, agent_switch } = await restoreSkillEvent(event.id, force);
      if (already_restored)
        addToast({ type: "info", title: "Already undone", message: "Nothing needed to change." });
      else if (agent_switch && event.skill) {
        const movedCopy = event.kind === "park" || event.kind === "unpark";
        addToast(undoneSwitchToast(event.skill, agent_switch, movedCopy));
      } else addToast(undoneToast(event));
      onRestored();
      setIsRestoring(false);
    } catch (err) {
      const message = err instanceof Error ? err.message : "Unknown error";
      if (!force && shouldOfferForceRestore(event, err)) {
        const proceed = await ask(
          `${message}\n\nRestoring anyway will back up the current content first, so it stays restorable.`,
          { title: "Content has changed", kind: "warning" },
        );
        if (proceed) {
          await runRestore(true);
          setIsRestoring(false);
          return;
        }
      } else {
        addToast({ type: "error", title: "Couldn't restore", message });
      }
      setIsRestoring(false);
    }
  };

  const handleRestoreClick = async () => {
    const confirmed = await ask(`${restoreDescription(event)}?`, {
      title: "Restore",
      kind: "info",
    });
    if (!confirmed) return;
    await runRestore(false);
  };

  return { isRestoring, handleRestoreClick };
}

/** Status text before the time, only when the event did not finish: "done" is every normal row. */
function EventStatus({ status }: { status: string }) {
  if (status === "done") return null;
  const isFailed = status === "failed";
  const isInterrupted = status === "interrupted";
  return (
    <span
      className={`text-small font-medium ${
        isFailed ? "text-error-text" : isInterrupted ? "text-warning" : "text-text-tertiary"
      }`}
    >
      {status.charAt(0).toUpperCase() + status.slice(1)}
    </span>
  );
}

/**
 * The row's actions: Restore, or why it can't restore, and "Reveal in Finder" for backed-up events.
 * They cover the time while the row is hovered or holds focus, so a resting list shows only what
 * happened and when.
 */
function EventActions({
  event,
  isRestoring,
  onRestoreClick,
  reasonId,
}: {
  event: SkillEvent;
  isRestoring: boolean;
  onRestoreClick: () => void;
  reasonId: string;
}) {
  const addToast = useAppStore((state) => state.addToast);
  const revealSkillBackup = useAppStore((state) => state.revealSkillBackup);

  const handleReveal = () => {
    if (!event.backup_path) return;
    revealSkillBackup(event.id).catch((err) => {
      addToast({
        type: "error",
        title: "Couldn't reveal in Finder",
        message: err instanceof Error ? err.message : "Unknown error",
      });
    });
  };

  return (
    <div className="pointer-events-none absolute inset-y-0 right-0 flex items-center gap-1 bg-bg-primary pl-3 whitespace-nowrap opacity-0 group-focus-within/row:pointer-events-auto group-focus-within/row:opacity-100 group-hover/row:pointer-events-auto group-hover/row:opacity-100 has-aria-busy:pointer-events-auto has-aria-busy:opacity-100">
      {canRestoreSkillEvent(event) ? (
        <Button variant="outline" size="xs" onClick={onRestoreClick} busy={isRestoring}>
          Restore
        </Button>
      ) : (
        <span id={reasonId} className="text-small text-text-tertiary">
          {event.restore_unavailable_reason ?? restoreUnavailableReason(event)}
        </span>
      )}
      {event.backup_path && (
        <TooltipControl content="Reveal in Finder">
          <Button
            variant="ghost"
            size="icon-xs"
            aria-label="Reveal in Finder"
            className="text-text-tertiary"
            onClick={handleReveal}
          >
            <FolderOpen />
          </Button>
        </TooltipControl>
      )}
    </div>
  );
}

function EventRow({ event, onRestored }: { event: SkillEvent; onRestored: () => void }) {
  const { isRestoring, handleRestoreClick } = useRestoreEvent(event, onRestored);
  const iconColor =
    event.status === "failed"
      ? "text-error"
      : event.status === "interrupted"
        ? "text-warning"
        : "text-text-tertiary";
  const harnessLabel = event.harness ? agentDisplayName(event.harness) : null;
  const subject = event.skill || (harnessLabel ?? kindLabel(event.kind));
  // An agent-only event names the agent as its subject; a skill event for one agent names it here.
  const agent =
    event.skill && harnessLabel && !KINDS_THAT_NAME_THEIR_AGENT.has(event.kind)
      ? ` · ${harnessLabel}`
      : "";
  const id = useId();
  // A row with no button takes focus itself, so Tab still shows why it cannot be restored. As a
  // named group, a screen reader says what happened on focus, then why it cannot be restored.
  const focusable = !canRestoreSkillEvent(event) && !event.backup_path;

  return (
    <div
      tabIndex={focusable ? 0 : undefined}
      role={focusable ? "group" : undefined}
      aria-labelledby={focusable ? `${id}-subject ${id}-what` : undefined}
      aria-describedby={focusable ? `${id}-reason` : undefined}
      className="group/row relative flex h-8 items-center gap-3 rounded-sm border-b border-border-subtle px-2 outline-none last:border-b-0 focus-visible:ring-1 focus-visible:ring-text-secondary"
    >
      <div className="flex min-w-0 flex-1 items-center gap-2">
        {iconForKind(event.kind, iconColor)}
        <ClippedTooltip content={subject}>
          <span
            id={`${id}-subject`}
            className="min-w-0 shrink truncate text-body text-text-primary"
          >
            {subject}
          </span>
        </ClippedTooltip>
        <span
          id={`${id}-what`}
          className="min-w-0 shrink-[2] truncate text-small text-text-tertiary"
        >
          {eventLabel(event, harnessLabel)}
          {agent}
        </span>
      </div>
      {event.drift === "drifted" && (
        <span className="shrink-0 text-small text-warning">Files changed since this action</span>
      )}
      <EventStatus status={event.status} />
      {canRestoreSkillEvent(event) && (
        // At rest, marks the rows that Restore can undo; the button itself shows on hover.
        <RotateCcw aria-hidden size={12} className="shrink-0 text-text-tertiary" />
      )}
      <span className="shrink-0 text-small text-text-tertiary tabular-nums">
        {formatRelativeTime(event.ts)}
      </span>
      <EventActions
        event={event}
        isRestoring={isRestoring}
        onRestoreClick={handleRestoreClick}
        reasonId={`${id}-reason`}
      />
    </div>
  );
}

/** localStorage key: the person dismissed the note about the older history folder. */
const OLDER_HISTORY_DISMISSED_KEY = "older-history-note-dismissed";

function olderHistoryNoteDismissed(): boolean {
  try {
    return localStorage.getItem(OLDER_HISTORY_DISMISSED_KEY) !== null;
  } catch {
    return false;
  }
}

interface OlderHistoryNoteProps {
  folder: string;
  unreadable: boolean;
}

function OlderHistoryNote({ folder, unreadable }: OlderHistoryNoteProps) {
  const [dismissed, setDismissed] = useState(olderHistoryNoteDismissed);
  // A dismissed explanation must never hide a later read failure.
  if (dismissed && !unreadable) return null;
  const dismiss = () => {
    try {
      localStorage.setItem(OLDER_HISTORY_DISMISSED_KEY, "1");
    } catch {
      // Without storage the note comes back on the next start.
    }
    setDismissed(true);
  };
  return (
    <div className="mb-3 flex items-center gap-3 text-small text-text-secondary">
      <p className="m-0 min-w-0 flex-1 text-wrap-pretty">
        {unreadable ? "Couldn’t read older changes from " : "Older changes are saved in "}
        <span className="font-mono">{homeRelativePath(folder)}</span>.
      </p>
      {!unreadable && (
        <Button variant="ghost" size="xs" className="-mr-2" onClick={dismiss}>
          Dismiss
        </Button>
      )}
    </div>
  );
}

interface SkillHistorySectionProps {
  /** The snapshot's `skills_revision`: a new one means a change may have added a row. */
  skillsRevision?: number;
}

/**
 * The Activity view's History section: every event store row, newest first.
 * Loaded again when the skills change, because Activity stays mounted under a
 * skill page opened from it, and after each restore.
 */
export function SkillHistorySection({ skillsRevision }: SkillHistorySectionProps) {
  const addToast = useAppStore((state) => state.addToast);
  const listSkillEvents = useAppStore((state) => state.listSkillEvents);
  const history = useLoad(`skill-events:${skillsRevision}`, listSkillEvents, {
    keepPreviousData: true,
    // A refetch that fails after a restore keeps the rows it had, which is not worth a toast.
    onFailed: (message) => {
      if (history.data === undefined)
        addToast({ type: "error", title: "Couldn't load history", message });
    },
  });
  const events = history.data?.events;
  const refresh = history.reload;
  useWindowEvent("focus", refresh);

  return (
    <PageSection title="History">
      {history.data?.older_folder && (
        <OlderHistoryNote
          folder={history.data.older_folder}
          unreadable={history.data.older_unreadable}
        />
      )}
      {!events ? (
        <p className="text-wrap-pretty text-body text-text-tertiary">
          {history.error === null ? "Loading…" : "Couldn’t load history."}
        </p>
      ) : events.length === 0 ? (
        !history.data?.older_unreadable && (
          <p className="text-wrap-pretty text-body text-text-tertiary">No events recorded yet.</p>
        )
      ) : (
        <CappedList
          items={events}
          render={(event) => <EventRow key={event.id} event={event} onRestored={refresh} />}
        />
      )}
    </PageSection>
  );
}
