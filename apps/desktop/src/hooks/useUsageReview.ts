import type { SkillCompare, SkillSnapshot } from "@skill-studio/lib";
import { useUsageCompare } from "./useStoreReports";

const groups = {
  park: "park",
  make_visible: "description",
  manual_only: "settings",
  turn_off: "settings",
  keep: "keep",
  not_enough_evidence: "wait",
} as const satisfies Record<SkillCompare["advice"], string>;

export type ReviewGroup = (typeof groups)[keyof typeof groups] | "action" | "all";

export function inReview(group: ReviewGroup, answer: SkillCompare | undefined) {
  if (group === "all") return true;
  if (!answer) return false;
  const kind = groups[answer.advice];
  return group === "action" ? kind !== "keep" && kind !== "wait" : group === kind;
}

// Home and Skills must invalidate the same cached comparison after a change to readers,
// files, activity or history coverage, even when the change happened on another page.
export function useUsageReview(snapshot: SkillSnapshot, active: boolean) {
  const indexing = Object.values(snapshot.history_status ?? {}).includes("indexing");
  const key =
    active && !indexing
      ? JSON.stringify([
          snapshot.history_status,
          snapshot.agents_with_history,
          snapshot.scan_partial,
          snapshot.skills.map((s) => [
            s.name,
            s.parked,
            s.health.readers,
            s.deployments.map((d) => [d.path, d.content_hash]),
          ]),
          snapshot.invocations.map((s) => [s.skill, s.by_harness_30_days, s.by_trigger_30_days]),
        ])
      : null;
  const report = useUsageCompare(key, true);
  const pending = !report || report.refreshing || indexing;
  const data = pending ? undefined : report.data;
  const partial = snapshot.scan_partial || data?.partial;
  const answers = new Map<string, SkillCompare>();
  for (const { skill, compare } of data?.rows ?? []) {
    // Keep positive evidence like a clipped description when another read failed.
    if (skill && compare && !(partial && compare.advice === "park")) answers.set(skill, compare);
  }
  const warning =
    report?.error ||
    (partial && (data?.notes?.[0] || "Some skill folders or history could not be read."));
  return { answers, pending, warning };
}
