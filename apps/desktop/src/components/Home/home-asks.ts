// ============================================================================
// home-asks - What needs the user on Home: the counts that open Skills
// filtered to them, the skills named under them, and one prompt line per item
// for an agent with the Skill Studio MCP server. Counts, names and prompt come
// from the same lists, so they agree.
// ============================================================================

import {
  attentionGroups,
  attentionIssues,
  formatCount,
  issueBrief,
  joinNames,
  ownSkillsView,
  skillsWithUpdates,
  unusedSkills,
  updateBrief,
} from "@skill-studio/lib";
import type {
  AttentionCategory,
  HealthIssue,
  IssueBrief,
  SkillListFilter,
  SkillSnapshot,
} from "@skill-studio/lib";
import type { HomeAgent } from "./home-agents";

export const plural = (n: number, one: string, many = `${one}s`) =>
  `${formatCount(n)} ${n === 1 ? one : many}`;

/** Names in a prompt: all of them up to ten, then a count the agent can look up itself. */
function names(list: string[]): string {
  const shown = list.slice(0, 10);
  const rest = list.length - shown.length;
  return rest > 0 ? `${shown.join(", ")} and ${formatCount(rest)} more` : shown.join(", ");
}

/** The skill names behind each Home count. Broken, warnings and updates share no name: a skill is
 * in the most serious one, as on Skills. */
export interface HomeCounts {
  broken: string[];
  warnings: string[];
  updates: string[];
  unused: string[];
  /** Skills, also in `broken` or `warnings`, with a script that hides the code it runs. */
  hiddenCode: string[];
  /** Skills, also in `broken` or `warnings`, whose source is on the list of sources reported for
   * malware. */
  reportedSource: string[];
  /** What is wrong with a broken, warnings or updates skill, by name: its most serious issue in
   * a few words, or that an update is available. */
  why: Record<string, IssueBrief>;
}

/**
 * Home's counts. `agents` are the agents the user keeps: an agent they turned off adds no use
 * and no history to "unused", as on the Skills filter the count opens.
 */
export function homeCounts(
  snapshot: SkillSnapshot,
  agents: readonly string[] | undefined,
): HomeCounts {
  const own = ownSkillsView(snapshot.skills);
  // Each count opens Skills, which lists no parked skill, so none is counted here either.
  const live = own.filter((skill) => !skill.parked);
  const liveIssues = attentionIssues(snapshot.skills).filter((issue) => !issue.skill.parked);
  const { broken, warnings } = attentionGroups(liveIssues);
  // One skill with two broken links still counts once, as on Skills.
  const skillNames = (issues: HealthIssue[]) => [...new Set(issues.map((i) => i.skill.name))];
  const allUpdates = skillsWithUpdates(snapshot).filter((skill) => !skill.parked);
  const why: Record<string, IssueBrief> = {};
  // Safety first: a skill can be broken for one agent and still run hidden code in another.
  const hidden = warnings.filter((issue) => issue.kind === "hidden-code");
  const reported = warnings.filter((issue) => issue.kind === "reported-source");
  for (const issue of [...hidden, ...reported, ...broken, ...warnings])
    why[issue.skill.name] ??= issueBrief(issue);
  for (const skill of allUpdates) why[skill.name] ??= updateBrief();
  const brokenNames = new Set(skillNames(broken));
  const withWarnings = new Set(skillNames(warnings).filter((name) => !brokenNames.has(name)));
  const updates = allUpdates.flatMap(({ name }) =>
    brokenNames.has(name) || withWarnings.has(name) ? [] : [name],
  );
  return {
    broken: [...brokenNames],
    warnings: [...withWarnings],
    updates,
    unused: unusedSkills(live, snapshot, agents).map((skill) => skill.name),
    hiddenCode: skillNames(hidden),
    reportedSource: skillNames(reported),
    why,
  };
}

/** One skill named under Needs attention. */
export interface HomeNeed {
  /** The most serious category the skill is in, the one Skills groups it under. */
  category: AttentionCategory;
  name: string;
  /** What is wrong, in a few words, and the one fact that leaves out. */
  why: IssueBrief;
}

/** The Skills filter that lists every skill `homeNeeds` names. */
export const NEEDS_FILTER: Partial<SkillListFilter> = { attention: "any" };

/** The skills behind the broken, warnings and updates counts, in that order. Skills
 * with a safety warning come before all others, because Home shows only the first rows.
 * Built from the counts' own names, so a count and its rows cannot disagree. */
export function homeNeeds(counts: HomeCounts): HomeNeed[] {
  const groups: [AttentionCategory, string[]][] = [
    ["broken", counts.broken],
    ["warning", counts.warnings],
    ["update", counts.updates],
  ];
  const needs = groups.flatMap(([category, list]) =>
    list.map((name) => ({ category, name, why: counts.why[name] ?? { text: "", more: [] } })),
  );
  const unsafe = (need: HomeNeed) =>
    counts.hiddenCode.includes(need.name) || counts.reportedSource.includes(need.name);
  return [...needs.filter(unsafe), ...needs.filter((need) => !unsafe(need))];
}

export interface HomeTask {
  id: "broken" | "warnings" | "updates" | "review" | `cut:${string}`;
  /** The prompt line, an instruction that starts with a verb. */
  line: string;
}

export interface HomeCount {
  id: "broken" | "warnings" | "updates";
  count: number;
  word: string;
  tone: "error" | "warning" | "neutral";
  /** The Skills filter that lists exactly these skills. */
  filter: Partial<SkillListFilter>;
}

/** Shortened descriptions, missing descriptions and missing skills, when estimated. */
function cutParts(agent: HomeAgent): string {
  return joinNames(
    [
      agent.shortened?.length ? `shortens ${plural(agent.shortened.length, "description")}` : "",
      agent.nameOnly?.length ? `lists ${plural(agent.nameOnly.length, "skill")} by name only` : "",
      agent.notListed?.length ? `leaves ${plural(agent.notListed.length, "skill")} out` : "",
    ].filter(Boolean),
  );
}

/** Home's headline when the only thing to hand over is a skill list that cuts skills: without
 * it, the card would offer a prompt and not say what for. Null when no skill list cuts. */
export function cutHeadline(agents: HomeAgent[]): string | null {
  const cutting = agents.filter((agent) => cutParts(agent) !== "");
  if (cutting.length === 0) return null;
  if (cutting.length === 1) return `${cutting[0].label} ${cutParts(cutting[0])}`;
  return `${formatCount(cutting.length)} agents cut their skill lists`;
}

const REVIEW =
  "Compare usage across all agents in Skill Studio. Only suggest skills marked Park and wait for my approval.";

/** The skills an agent's list cuts. Omitted skills lead, so the ten-name preview cannot crowd
 * them out. */
const cutSkills = (agent: HomeAgent) => [
  ...(agent.notListed ?? []),
  ...(agent.nameOnly ?? []),
  ...(agent.shortened ?? []),
];

export function cutLine(agent: HomeAgent): string | null {
  const parts = cutParts(agent);
  if (!parts) return null;
  const cut = cutSkills(agent);
  if (!agent.nameOnly?.length && !agent.notListed?.length) {
    return `Check what ${agent.label} sees. It ${parts}: ${names(cut)}. Suggest how to make the important details visible and wait for my approval.`;
  }
  return `Make room in ${agent.label}'s skill list. It ${parts}: ${names(cut)}. ${REVIEW}`;
}

/** What the agent must know before it opens a skill in `list` whose script hides its code. Part
 * of each line that covers such a skill, because a line can be copied on its own. */
function hiddenCodeNote(list: string[], hiddenCode: string[]): string {
  const hidden = flaggedIn(list, hiddenCode);
  if (hidden.length === 0) return "";
  return ` Do not run any script from ${hidden.join(", ")}: a script there hides the code it runs, as malicious skills do. Read it as text only, tell me where the skill came from, and ask before you change it.`;
}

/** The same for a skill in `list` whose source is on the list of sources reported for malware. */
function reportedSourceNote(list: string[], reportedSource: string[]): string {
  const reported = flaggedIn(list, reportedSource);
  if (reported.length === 0) return "";
  return ` Do not use ${reported.join(", ")}: the source is on the list of sources reported for malware. Read it as text only, and ask before you change it.`;
}

/** An agent's skill list calls a plugin's skill `plugin:skill`. */
function flaggedIn(list: string[], flagged: string[]): string[] {
  return list.filter((name) => flagged.some((f) => name === f || name.endsWith(`:${f}`)));
}

/** The prompt lines and the counts, most harmful first. `review` are the unused skills the usage
 * review has a suggestion for; the other unused skills need nothing, so no line names them. */
export function homeAsks(
  counts: Omit<HomeCounts, "why">,
  agents: HomeAgent[],
  review: readonly string[] = [],
) {
  const tasks: HomeTask[] = [];
  const chips: HomeCount[] = [];
  const { broken, warnings, updates, hiddenCode, reportedSource } = counts;
  const addTask = (id: HomeTask["id"], line: string, covers: string[]) =>
    tasks.push({
      id,
      line: line + hiddenCodeNote(covers, hiddenCode) + reportedSourceNote(covers, reportedSource),
    });
  if (broken.length) {
    addTask(
      "broken",
      `Fix the ${plural(broken.length, "broken skill")}: ${names(broken)}.`,
      broken,
    );
    chips.push({
      id: "broken",
      count: broken.length,
      word: "broken",
      tone: "error",
      filter: { attention: "broken" },
    });
  }
  if (warnings.length) {
    addTask(
      "warnings",
      `Check the ${plural(warnings.length, "skill")} with warnings and fix what you can: ${names(warnings)}.`,
      warnings,
    );
    chips.push({
      id: "warnings",
      count: warnings.length,
      word: warnings.length === 1 ? "warning" : "warnings",
      tone: "warning",
      filter: { attention: "warning" },
    });
  }
  if (updates.length) {
    addTask(
      "updates",
      `Show me what changed in the ${plural(updates.length, "skill")} with updates, then update the ones I approve: ${names(updates)}.`,
      updates,
    );
    chips.push({
      id: "updates",
      count: updates.length,
      word: updates.length === 1 ? "update" : "updates",
      tone: "neutral",
      filter: { attention: "update" },
    });
  }
  for (const agent of agents) {
    const line = cutLine(agent);
    if (line) addTask(`cut:${agent.id}`, line, cutSkills(agent));
  }
  if (review.length) {
    const covers = [...review];
    addTask(
      "review",
      `Review the ${plural(covers.length, "unused skill")} that Skill Studio has a suggestion for: ${names(covers)}. Compare usage across all agents in Skill Studio and explain each suggestion. Only suggest parking skills marked Park. Wait for my approval before making changes.`,
      covers,
    );
  }
  return { tasks, chips };
}

const lowerFirst = (text: string) => text.charAt(0).toLowerCase() + text.slice(1);

export const PROMPT_OPENING = "Use the Skill Studio MCP tools to sort out my skills:";
export const PROMPT_CLOSING = "Tell me what you changed.";

/** One prompt for the given tasks: a single task reads as one sentence, more as a list. */
export function promptFor(tasks: HomeTask[]): string {
  if (tasks.length === 1)
    return `Use the Skill Studio MCP tools to ${lowerFirst(tasks[0].line)} ${PROMPT_CLOSING}`;
  return [PROMPT_OPENING, ...tasks.map((task) => `- ${task.line}`), PROMPT_CLOSING].join("\n");
}
