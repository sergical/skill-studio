import type { SkillCompare } from "@skill-studio/lib";
import { adviceLabel } from "../../lib/skill-advice";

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
