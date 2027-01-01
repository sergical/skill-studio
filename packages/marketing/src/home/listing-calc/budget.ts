// Listing budget estimate for the homepage calculator. Equal-length example skills, no model
// names, a context window only.

import examples from "../../data/homepage-examples.json";

export const CONTEXT_WINDOWS = [
  { tokens: 128_000, label: "128K" },
  { tokens: 200_000, label: "200K" },
  { tokens: 400_000, label: "400K" },
  { tokens: 1_000_000, label: "1M" },
] as const;

export const DEFAULT_WINDOW = 3;
export const DEFAULT_SKILLS = examples.budget.skills;
export const DEFAULT_PROJECT_SKILLS = 30;
export const MIN_SKILLS = 10;
export const MAX_SKILLS = 400;
export const MAX_PROJECT_SKILLS = 100;

const CHARS_PER_TOKEN = 4;
const NAME = examples.budget.name_chars;
const DESCRIPTION = examples.budget.description_chars;

/** `skillListingBudgetFraction`: Claude Code's default, and the stops the calculator offers. */
const CLAUDE_DEFAULT_FRACTION = 0.01;
// Official Claude Code settings: fraction > 0 and ≤ 1 (100%), default 0.01.
// https://code.claude.com/docs/en/settings-reference#skilllistingbudgetfraction
// Skill Studio mirrors that filter in listing_cost.rs. The calculator soft-caps at 10%:
// above that the listing usually costs more than it helps; this page teaches a budget, not a sink.
export const CLAUDE_FRACTIONS = [0.001, 0.0025, 0.005, 0.01, 0.02, 0.05, 0.1];
export const CLAUDE_DEFAULT_FRACTION_INDEX = CLAUDE_FRACTIONS.indexOf(CLAUDE_DEFAULT_FRACTION);
// Codex sizes its list at 2% of the window. Only an explicit `skills.max_context_tokens`
// replaces that, and Codex caps that setting, not the 2% default, at 10,000 tokens.
const CODEX_SHARE = 0.02;
export const CODEX_MAX_CONTEXT_TOKENS = examples.budget.codex.thresholds.cap;

export interface ClaudeEstimate {
  agent: "claude";
  total: number;
  fraction: number;
  /** The fraction of the window, in tokens. Claude Code counts the list in characters. */
  budgetTokens: number;
  budget: number;
  needed: number;
  described: number;
  nameOnly: number;
}

export interface CodexEstimate {
  agent: "codex";
  total: number;
  /** The `skills.max_context_tokens` in use, or null for 2% of the window. */
  override: number | null;
  budget: number;
  leftOut: number;
}

/** Claude Code lists every name first, then adds descriptions until its budget runs out. */
export function estimateClaude(
  contextTokens: number,
  total: number,
  fraction = CLAUDE_DEFAULT_FRACTION,
): ClaudeEstimate {
  const budgetTokens = contextTokens * fraction;
  const budget = Math.max(1, Math.floor(budgetTokens * CHARS_PER_TOKEN));
  const base = { agent: "claude" as const, total, fraction, budgetTokens, budget };
  const nameWidth = NAME + 2;
  const fullWidth = NAME + 4 + DESCRIPTION;
  const joins = Math.max(0, total - 1);
  const needed = total * fullWidth + joins;
  if (needed <= budget) return { ...base, needed, described: total, nameOnly: 0 };
  const left = budget - total * nameWidth - joins;
  const described = Math.max(0, Math.min(total, Math.floor(left / (fullWidth - nameWidth))));
  return { ...base, needed, described, nameOnly: total - described };
}

function codexBudget(contextTokens: number, override: number | null) {
  if (override !== null) return Math.min(CODEX_MAX_CONTEXT_TOKENS, Math.max(1, override));
  return Math.max(1, Math.floor(contextTokens * CODEX_SHARE));
}

/** Codex 0.176 and later list names and paths, and leave whole skills out past the budget. */
export function estimateCodex(
  contextTokens: number,
  total: number,
  override: number | null = null,
): CodexEstimate {
  const budget = codexBudget(contextTokens, override);
  const { roots_table_cost: rootCost, names_only_cost: listCost } =
    examples.budget.codex.thresholds;
  const line = (listCost - rootCost) / examples.budget.skills;
  const listed = Math.min(total, Math.floor(Math.max(0, budget - rootCost) / line));
  return { agent: "codex", total, override, budget, leftOut: total - listed };
}

const NUMBER = new Intl.NumberFormat("en-US");
export const format = (value: number) => NUMBER.format(value);

export function claudeSentence(result: ClaudeEstimate) {
  if (result.nameOnly === 0) return `All ${format(result.total)} skills keep their description.`;
  if (result.described === 0) return "Every skill appears by name only.";
  return `${format(result.nameOnly)} ${result.nameOnly === 1 ? "skill appears" : "skills appear"} by name only.`;
}

export function claudeFollowUp(result: ClaudeEstimate, contextTokens: number) {
  const fittingBudget = CLAUDE_FRACTIONS.find(
    (fraction) => estimateClaude(contextTokens, result.total, fraction).nameOnly === 0,
  );
  return fittingBudget
    ? `At ${formatPercent(fittingBudget)}, every description fits.`
    : "Try fewer skills or more context.";
}

export function codexSentence(result: CodexEstimate) {
  if (result.leftOut === 0)
    return `Codex lists all ${format(result.total)} skills by name and path, without descriptions.`;
  return `${format(result.leftOut)} of ${format(result.total)} skills are left out of the list.`;
}

const PERCENT = new Intl.NumberFormat("en-US", { style: "percent", maximumFractionDigits: 2 });
export const formatPercent = (fraction: number) => PERCENT.format(fraction);

export function claudeBudgetLine(result: ClaudeEstimate, windowLabel: string) {
  return `${formatPercent(result.fraction)} of ${windowLabel} is ${format(Math.round(result.budgetTokens))} tokens, about ${format(result.budget)} characters.`;
}

export function codexBudgetLine(result: CodexEstimate, windowLabel: string) {
  if (result.override === null)
    return `${formatPercent(CODEX_SHARE)} of ${windowLabel} is ${format(result.budget)} tokens.`;
  return `${format(result.budget)} tokens at any context window. Codex caps this setting at ${format(CODEX_MAX_CONTEXT_TOKENS)}.`;
}

export const CLAUDE_NOTE = `Assumes ${format(NAME)}-character names and ${format(DESCRIPTION)}-character descriptions.`;
export const CODEX_NOTE = `Assumes ${format(NAME)}-character names. Codex before 0.176 lists descriptions too.`;
