import { unusedSkills } from "@skill-studio/lib";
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
// files, history coverage, which skills are unused or their use by other agents, even when it
// happened on another page. More uses of a used skill change no suggestion here, and the
// comparison takes seconds on a large history.
export function useUsageReview(snapshot: SkillSnapshot, active: boolean, agents?: string[]) {
  const indexing = Object.values(snapshot.history_status ?? {}).includes("indexing");
  const unused = unusedSkills(snapshot.skills, snapshot, agents);
  const uses = new Map(snapshot.invocations.map((s) => [s.skill, s]));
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
          unused.map((s) => [
            s.name,
            uses.get(s.name)?.by_harness_30_days,
            uses.get(s.name)?.by_trigger_30_days,
          ]),
        ])
      : null;
  const report = useUsageCompare(key, snapshot);
  const refreshing = !report || report.refreshing || indexing;
  const data = indexing ? undefined : report?.data;
  const pending = refreshing && !data;
  const partial = snapshot.scan_partial || data?.partial;
  const answers = new Map<string, SkillCompare>();
  for (const { skill, compare } of data?.rows ?? []) {
    if (skill && compare) answers.set(skill, compare);
  }
  // A filter on the list must never restore Park when the comparison missed a skill.
  const missing = data && unused.some((s) => !s.parked && !answers.has(s.name));
  if (partial || missing) {
    for (const [name, answer] of answers) if (answer.advice === "park") answers.delete(name);
  }
  const warning =
    report?.error ||
    (partial && (data?.notes?.[0] || "Some skill folders or history could not be read.")) ||
    (missing && "Some skills are missing from the comparison.");
  return { answers, pending, refreshing, warning };
}
