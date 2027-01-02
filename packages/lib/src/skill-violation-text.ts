// ============================================================================
// skill-violation-text - turns the validator's own strings into one sentence a
// reader can take in at a glance. The raw list stacks as
// "missing required frontmatter field: name / missing required frontmatter
// field: description", which reads as machine output rather than as a problem
// the reader can act on. Each kind also gets one sentence on what the agents
// do with it (measured behaviour: docs/agent-skill-conventions.md).
// ============================================================================

import type { AgentId } from "./skill-types.generated";

/** "name", "name and description", "name, description, and license". */
function andList(items: string[]): string {
  if (items.length === 1) return items[0];
  if (items.length === 2) return `${items[0]} and ${items[1]}`;
  return `${items.slice(0, -1).join(", ")}, and ${items[items.length - 1]}`;
}

function asSentence(text: string): string {
  const trimmed = text.trim();
  const capitalized = trimmed.charAt(0).toUpperCase() + trimmed.slice(1);
  return /[.!?]$/.test(capitalized) ? capitalized : `${capitalized}.`;
}

/**
 * True for the YAML error an unquoted `: ` inside a plain value causes (`description: Use it when:
 * …`). Strict YAML reads it as a nested mapping. Codex and OpenCode quote the value and load the
 * skill, and Claude Code reads it line by line, so only pi skips it.
 */
export function isUnquotedColonYaml(violation: string): boolean {
  // The scanner adds this note only after checking the colon can be quoted (`UNQUOTED_COLON_NOTE`
  // in crates/skill-studio-core/src/frontmatter_repair.rs); bad indentation gives the same parser
  // message without it.
  return (
    violation.startsWith("invalid YAML frontmatter") &&
    violation.endsWith("(unquoted colon in a value)")
  );
}

/** The agents that skip a copy because of `violation`, as `describeSpecViolationImpact` says. */
export function agentsThatSkip(violation: string): readonly AgentId[] {
  if (violation === "missing required frontmatter field: name") return ["opencode"];
  if (isUnquotedColonYaml(violation)) return ["pi"];
  const isUnreadable =
    violation === "missing required frontmatter field: description" ||
    violation.startsWith("invalid YAML frontmatter");
  return isUnreadable ? ["codex", "opencode", "pi"] : [];
}

/** What the agents do with one violation, or "" when there is nothing to add. */
export function describeSpecViolationImpact(violation: string): string {
  if (violation === "missing required frontmatter field: description") {
    return "Codex, OpenCode, and pi skip it. Claude Code still loads it.";
  }
  if (violation === "missing required frontmatter field: name") {
    return "OpenCode skips it without a warning. Claude Code, Codex, and pi use the folder name.";
  }
  if (isUnquotedColonYaml(violation)) {
    return "pi skips it. Claude Code, Codex, and OpenCode still load it.";
  }
  if (violation.startsWith("invalid YAML frontmatter")) {
    return "Codex, OpenCode, and pi skip it. Claude Code loads it without its description.";
  }
  const mismatch = /^name "(.*)" does not match its directory name "(.*)"$/s.exec(violation);
  if (mismatch) {
    return `Claude Code calls it "${mismatch[2]}". Codex, OpenCode, and pi call it "${mismatch[1]}".`;
  }
  if (violation.startsWith('name "') || violation === "description exceeds 1024 characters") {
    return "Every agent still loads it. pi shows a warning.";
  }
  if (
    violation === "compatibility exceeds 500 characters" ||
    violation === "SKILL.md exceeds recommended 500 lines"
  ) {
    return "Every agent still loads it.";
  }
  return "";
}

/**
 * One human sentence per group of violations, then one impact sentence per distinct kind of
 * violation. Every missing frontmatter field collapses into a single clause, since a reader
 * fixing them opens the same file once; anything else keeps its own sentence.
 */
export function describeSpecViolations(violations: string[]): string {
  const missingFields: string[] = [];
  const others: string[] = [];
  for (const violation of violations) {
    const field = /^missing required frontmatter field: (.+)$/.exec(violation)?.[1];
    if (field) missingFields.push(field);
    else others.push(violation);
  }
  const sentences: string[] = [];
  if (missingFields.length > 0) {
    sentences.push(`SKILL.md has no ${andList(missingFields)} in its frontmatter.`);
  }
  sentences.push(...others.map(asSentence));
  const missingName = violations.includes("missing required frontmatter field: name");
  const missingDescription = violations.includes("missing required frontmatter field: description");
  // Said separately, the two impacts contradict each other (Claude Code "uses the folder name" vs "still loads it").
  const bothMissing = missingName && missingDescription;
  const impacts = new Set(
    violations
      .filter((v) => !(bothMissing && v.startsWith("missing required frontmatter field: ")))
      .map(describeSpecViolationImpact)
      .filter(Boolean),
  );
  if (bothMissing) {
    impacts.add(
      "Codex, OpenCode, and pi skip it. Claude Code still loads it, under the folder name.",
    );
  }
  return [...sentences, ...impacts].join(" ");
}
