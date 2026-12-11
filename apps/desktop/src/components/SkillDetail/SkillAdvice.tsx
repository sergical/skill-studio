import type { SkillCompare } from "@skill-studio/lib";
import { deploymentLabelFromAgentId } from "@skill-studio/lib";

/** What to do, in the imperative the advice means. */
function adviceLabel({ advice, advice_agent }: SkillCompare): string {
  const agent = advice_agent ? deploymentLabelFromAgentId(advice_agent) : "one agent";
  const labels = {
    make_visible: `Make visible in ${agent}`,
    turn_off: `Turn off for ${agent}`,
    manual_only: "Make manual only",
    park: "Park",
    not_enough_evidence: "Not enough evidence",
    keep: "Keep",
  } as const satisfies Record<SkillCompare["advice"], string>;
  return labels[advice];
}

/** The advice for one skill: what to do, why, and what else bears on it. */
export function SkillAdvice({
  compare,
  showAge,
}: {
  compare: SkillCompare;
  /** False where the page already shows an install date. */
  showAge: boolean;
}) {
  const linkedFrom = compare.linked_from ?? [];
  const facts = [
    showAge &&
      compare.days_here != null &&
      `On this computer ${compare.days_here} ${compare.days_here === 1 ? "day" : "days"}`,
    linkedFrom.length > 0 && `Linked from ${linkedFrom.join(", ")}`,
  ].filter(Boolean);
  return (
    <div
      role="group"
      aria-label="Advice"
      className="mt-3 rounded-lg border border-border-subtle bg-bg-secondary p-4"
    >
      <p className="text-body text-text-secondary">
        <strong className="font-medium text-text-primary">{adviceLabel(compare)}.</strong>{" "}
        {compare.why}
      </p>
      {facts.length > 0 && (
        <p className="mt-1 text-small text-text-tertiary">{facts.join(" · ")}</p>
      )}
    </div>
  );
}
