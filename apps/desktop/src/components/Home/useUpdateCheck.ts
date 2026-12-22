// ============================================================================
// useUpdateCheck - the source update check in the footer of Home's lead card: the
// newest summary (the snapshot's or a "Check for updates" result), its one-line
// caption, and the action that runs a new check.
// ============================================================================

import { startTransition, useActionState } from "react";
import { formatRelativeTime } from "@skill-studio/lib";
import type { BackgroundTaskStatus, SkillSnapshot } from "@skill-studio/lib";
import { useAppStore } from "../../store/appStore";

type UpdateCheckSummary = SkillSnapshot["update_check"];

type CheckResult =
  | { kind: "initial" }
  | { kind: "checked"; summary: UpdateCheckSummary }
  | { kind: "failed"; message: string; finishedAt: string | null };

export interface UpdateCheck {
  caption: string;
  /** Details stay available if the last background or manual check failed. */
  checkError: string | null;
  pending: boolean;
  check: () => void;
}

export function useUpdateCheck(
  summary: UpdateCheckSummary,
  task?: BackgroundTaskStatus,
): UpdateCheck {
  const checkSkillUpdates = useAppStore((state) => state.checkSkillUpdates);
  const [result, run, pending] = useActionState<CheckResult>(
    async () => {
      try {
        return { kind: "checked", summary: await checkSkillUpdates() };
      } catch (error) {
        return {
          kind: "failed",
          finishedAt: task?.last_finished_at ?? null,
          message: error instanceof Error ? error.message : String(error),
        };
      }
    },
    { kind: "initial" },
  );
  const resultAt = result.kind === "checked" ? result.summary.checked_at : null;
  const latest =
    result.kind === "checked" &&
    (!summary.checked_at || (resultAt !== null && resultAt >= summary.checked_at))
      ? result.summary
      : summary;
  // Both manual and automatic checks use the same worker. Its error includes source
  // failures even when the saved summary has a fresh timestamp and GitHub is signed in.
  const checking = pending || !!task?.running;
  const clickError =
    result.kind === "failed" && result.finishedAt === (task?.last_finished_at ?? null)
      ? result.message
      : null;
  const workerError = task?.last_error ?? clickError;
  const accountError =
    latest.gh_status !== "ok" ? (latest.message ?? "Could not check for updates") : null;
  const failure =
    accountError && workerError && !workerError.includes(accountError)
      ? [accountError, workerError].join("\n")
      : (workerError ?? accountError);
  // Only the current process knows about per-source failures on previous checks.
  const confirmed = task?.last_finished_at || result.kind === "checked";
  return {
    caption: checking
      ? ""
      : latest.checked_at
        ? `${confirmed ? "Checked" : "Last attempt"} ${formatRelativeTime(latest.checked_at)}`
        : "Not checked yet",
    checkError: checking ? null : failure,
    pending: checking,
    check: () => startTransition(run),
  };
}
