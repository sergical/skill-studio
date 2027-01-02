// ============================================================================
// Skill Studio - team pack capture fixture
// A coworker's Mac for the pack author walkthrough: a few
// personal skills, and a fictional team pack (acme/team-skills) with skills
// for marketing, sales, support, finance, design and engineering.
// ============================================================================

import type { InstalledSkill, SkillSnapshot } from "../../lib/src/index.ts";
import {
  buildHarnessSnapshot,
  deployment,
  HARNESS_HOME,
  skill,
} from "../../../apps/desktop/src/dev/harness/skill-fixture.ts";

export const TEAM_PACK = "acme/team-skills";

/** The team pack's skills, one line each, in the order the videos name them. */
export const TEAM_SKILLS: readonly (readonly [name: string, description: string])[] = [
  ["brand-voice", "Write in Acme's voice: plain, warm, no jargon."],
  ["launch-brief", "Turn a feature into a one-page launch brief."],
  ["sales-call-notes", "Summarize a sales call into next steps and risks."],
  ["support-reply", "Draft a support reply that follows the refund policy."],
  ["monthly-close", "Check the month-end close list and flag gaps."],
  ["figma-handoff", "Write a design handoff from a Figma link."],
  ["incident-summary", "Write the customer-facing incident summary."],
  ["pr-review", "Review a pull request against the team checklist."],
];

/** A skill the pack author adds upstream after the coworker installed the pack. */
export const NEW_UPSTREAM_SKILL = "customer-story";

/** The coworker changed this skill's tone by hand. */
export const EDITED_TEAM_SKILL = "brand-voice";

/** Team skills that have a newer version upstream in the "later" fixture. */
const BEHIND_TEAM_SKILLS = new Set(["support-reply", "launch-brief"]);

function personalSkill(name: string, description: string): InstalledSkill {
  return skill({
    name,
    description,
    source: "anthropics/skills",
    source_url: "https://github.com/anthropics/skills",
    source_kind: "skills-sh",
    deployments: [
      deployment({
        agent: "shared",
        scope: "global",
        path: `${HARNESS_HOME}/.agents/skills/${name}`,
        owner_kind: "skills-sh",
      }),
    ],
  });
}

function teamSkill(name: string, description: string): InstalledSkill {
  const behind = BEHIND_TEAM_SKILLS.has(name);
  const hash = name === EDITED_TEAM_SKILL ? `${name}-edited` : `${name}-v1`;
  return skill({
    name,
    description,
    source: TEAM_PACK,
    source_url: `https://github.com/${TEAM_PACK}`,
    source_kind: "skills-sh",
    has_update: behind,
    update_commit: behind ? "9f3c2ab" : null,
    deployments: [
      deployment({
        agent: "shared",
        scope: "global",
        path: `${HARNESS_HOME}/.agents/skills/${name}`,
        owner_kind: "skills-sh",
        content_hash: hash,
      }),
      deployment({
        agent: "claude-code",
        scope: "global",
        path: `${HARNESS_HOME}/.claude/skills/${name}`,
        owner_kind: "skills-sh",
        is_symlink: true,
        content_hash: hash,
      }),
    ],
  });
}

const PERSONAL = [
  personalSkill("pdf", "Read, fill and merge PDF files."),
  personalSkill("xlsx", "Build and check spreadsheets with formulas."),
  personalSkill("pptx", "Make and edit slide decks."),
];

/** Upstream-only skills for the mock `pack_add` and `pack_list --remote`. */
export function teamUpstreamOnly(later: boolean) {
  return {
    [TEAM_PACK]: later ? [NEW_UPSTREAM_SKILL] : TEAM_SKILLS.map(([name]) => name),
  };
}

/**
 * `first`: the coworker's Mac before the team pack. `later`: the pack is
 * installed, the author pushed changes, and one skill has local edits.
 */
export function buildTeamSnapshot(later: boolean): SkillSnapshot {
  const base = buildHarnessSnapshot();
  const team = later ? TEAM_SKILLS.map(([name, text]) => teamSkill(name, text)) : [];
  return {
    ...base,
    skills: [...PERSONAL, ...team],
    projects: [],
    project_folders: [],
    invocations: [],
    update_check: {
      ...base.update_check,
      updates_available: later ? BEHIND_TEAM_SKILLS.size : 0,
    },
  };
}
