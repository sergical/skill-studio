// ============================================================================
// skill-attention - What needs the user, in one order of priority: Broken
// (an agent does not load the skill), then Warnings, then Updates. A skill is
// in one category, the worst that applies. Home's counts and the Skills
// page's groups and filter read it from here, so a count is the same number
// on every screen and the three add up.
// ============================================================================

import { HEALTH_ISSUE_KIND_ORDER } from "./skill-health";
import type { HealthIssue } from "./skill-health";
import type { InstalledSkill } from "./skill-types";
import { hasUpdate } from "./skill-updates";

/** One thing that needs the user. `ATTENTION_ORDER` ranks them. */
export type AttentionCategory = "broken" | "warning" | "update";

/** Most serious first: a skill no agent loads outranks a warning, which outranks an update. */
export const ATTENTION_ORDER = [
  "broken",
  "warning",
  "update",
] as const satisfies readonly AttentionCategory[];

/** The Skills filter's choice: one category, or `"any"` for all three in `ATTENTION_ORDER`. */
export type AttentionFilter = AttentionCategory | "any";

/** Why a skill needs the user: the one category it is in and the problem that put it there. */
export interface SkillAttention {
  /** The worst category that applies: a skill with a warning and an update is under Warnings. */
  category: AttentionCategory;
  /** The problem to name first; `null` when the skill only has an update. */
  issue: HealthIssue | null;
}

/** The category an issue counts in: the core rule's level (Broken: an agent does not load it). */
export function issueAttentionCategory(issue: HealthIssue): "broken" | "warning" {
  return issue.level;
}

/** The two kinds about safety: a row names them before anything else, also in a broken skill. */
const isSafetyIssue = ({ kind }: HealthIssue) =>
  kind === "hidden-code" || kind === "reported-source";

/** How early an issue is named: safety, then the worse category, then `HEALTH_ISSUE_KIND_ORDER`. */
function issueRank(issue: HealthIssue): number {
  const kind = HEALTH_ISSUE_KIND_ORDER.indexOf(issue.kind);
  const isLater = !isSafetyIssue(issue) && issueAttentionCategory(issue) !== "broken";
  return kind + (isLater ? HEALTH_ISSUE_KIND_ORDER.length : 0);
}

/** What each skill needs, keyed by skill name; a skill that needs nothing has no entry. `issues`
 * is `attentionIssues(skills)`; updates come from the background update check. */
export function attentionBySkill(
  skills: readonly InstalledSkill[],
  issues: readonly HealthIssue[],
): Map<string, SkillAttention> {
  const bySkill = new Map<string, SkillAttention>();
  for (const issue of issues) {
    const found = bySkill.get(issue.skill.name);
    const category = issueAttentionCategory(issue);
    bySkill.set(issue.skill.name, {
      category: found?.category === "broken" ? "broken" : category,
      issue: found?.issue && issueRank(found.issue) <= issueRank(issue) ? found.issue : issue,
    });
  }
  for (const skill of skills)
    if (hasUpdate(skill) && !bySkill.has(skill.name))
      bySkill.set(skill.name, { category: "update", issue: null });
  return bySkill;
}

/** The category a skill shows under, or `null` when it needs nothing `filter` covers. */
export function attentionCategoryOf(
  attention: SkillAttention | undefined,
  filter?: AttentionFilter,
): AttentionCategory | null {
  if (!attention) return null;
  return !filter || filter === "any" || filter === attention.category ? attention.category : null;
}

/** How many skills each attention pick lists. The three categories add up to `any`. */
export interface AttentionCounts {
  broken: number;
  warning: number;
  update: number;
  any: number;
}

/** How many skills each category holds. */
export function attentionCounts(
  bySkill: ReadonlyMap<string, SkillAttention>,
  skills: readonly InstalledSkill[],
): AttentionCounts {
  const counts: AttentionCounts = { broken: 0, warning: 0, update: 0, any: 0 };
  for (const skill of skills) {
    const category = attentionCategoryOf(bySkill.get(skill.name));
    if (!category) continue;
    counts.any += 1;
    counts[category] += 1;
  }
  return counts;
}
