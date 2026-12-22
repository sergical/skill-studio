import type { SkillCompare } from "@skill-studio/lib";
import { agentDisplayName } from "@skill-studio/lib";

/** What to do, in the imperative the advice means. */
export function adviceLabel({ advice, advice_agent }: SkillCompare): string {
  const agent = advice_agent ? agentDisplayName(advice_agent) : "one agent";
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
