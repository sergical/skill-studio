// ============================================================================
// useUpdateCheck - the source update check on Home's lead card: when it last
// ran, what stopped it from checking every skill, and the action that runs a
// new check.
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
  /** Why the last check, in the background or asked for here, missed some skills. It stays while
   * a new check runs, so the line that says it does not come and go. */
  missed: string | null;
  pending: boolean;
  /** The person ran the last check here and it has ended. */
  ranHere: boolean;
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
    latest.gh_status !== "ok" ? (latest.message ?? "Couldn't check for updates") : null;
  const failure =
    accountError && workerError && !workerError.includes(accountError)
      ? [accountError, workerError].join("\n")
      : (workerError ?? accountError);
  return {
    caption: checking
      ? ""
      : latest.checked_at
        ? `Last checked ${formatRelativeTime(latest.checked_at)}`
        : "Not checked yet",
    missed: failure,
    pending: checking,
    ranHere: result.kind !== "initial" && !checking,
    check: () => startTransition(run),
  };
}
