// ============================================================================
// issue-brief - What is wrong with a skill in a few words, for a row that has
// room for one short line: Home's Needs attention list. One wording per
// problem, so every short form says the same thing. The text never repeats
// the state word shown beside it ("Broken"), and never holds an absolute
// path. `more` is the one fact the line leaves out, for the row's tooltip.
// ============================================================================

import type { HealthIssue } from "./skill-health";
import { homeRelativePath } from "./skill-path-format";
import type { Deployment } from "./skill-types";
import { describeSpecViolationImpact } from "./skill-violation-text";

/** One line of a tooltip: a few words that may wrap, a name kept on one line, or a path kept on
 * one line in monospace. */
export interface BriefLine {
  text: string;
  /** A name: breaking it in two reads as two names. */
  oneLine?: boolean;
  /** A path or a command. */
  mono?: boolean;
}

export interface IssueBrief {
  /** What is wrong, in a few words. */
  text: string;
  /** What the text leaves out: a path from the home folder, or what the problem causes. */
  more: BriefLine[];
}

/** Where a copy is, without the "Global" every global copy shares: "OpenCode",
 * "Universal folder", "acme-dashboard · Codex". */
function place(deployment: Deployment): string {
  const agent = deployment.agent === "shared" ? "Universal folder" : deployment.agent;
  const project =
    deployment.scope === "project" && deployment.project_path
      ? deployment.project_path.split("/").filter(Boolean).pop()
      : undefined;
  return project ? `${project} · ${agent}` : agent;
}

const sentence = (text: string): BriefLine[] => (text ? [{ text }] : []);

/** The short form of one health issue. */
export function issueBrief(issue: HealthIssue): IssueBrief {
  const { skill } = issue;
  const copy = (id: string | null | undefined) =>
    id ? skill.deployments.find((deployment) => deployment.id === id) : undefined;
  switch (issue.kind) {
    case "broken-symlink": {
      const broken = (skill.health?.problems ?? [])
        .filter((problem) => problem.code === "broken_link")
        .flatMap((problem) => copy(problem.copy) ?? []);
      const [first] = broken;
      if (!first) return { text: "Link points nowhere", more: [] };
      const target = homeRelativePath(first.symlink_target ?? first.path);
      return broken.length > 1
        ? { text: `${broken.length} links point nowhere`, more: [] }
        : {
            text: `Link points nowhere · ${place(first)}`,
            more: [{ text: "Missing folder" }, { text: target, mono: true }],
          };
    }
    case "duplicate": {
      const drifting = issue.problems.flatMap((problem) => copy(problem.copy) ?? []);
      const reference = copy(issue.problems[0]?.other_copy);
      return {
        text:
          drifting.length === 1
            ? `Copy differs · ${place(drifting[0])}`
            : `${drifting.length} copies differ`,
        more: sentence(reference ? `Compared with the copy in ${place(reference)}` : ""),
      };
    }
    case "linked-root": {
      const agent = issue.harnessLabel ?? "An agent";
      return {
        text: `${agent} links the whole Universal folder`,
        more: [{ text: `Skills can’t be turned off for ${agent} one at a time` }],
      };
    }
    case "parked-but-reinstalled":
      return {
        text: "Parked copy left behind",
        more: [{ text: "A live copy is back in the same folder" }],
      };
    case "spec-violation":
      return {
        text: "No description an agent can read",
        more: sentence(describeSpecViolationImpact(issue.problems[0]?.message ?? "")),
      };
    case "spec-warning":
      return {
        text: "Loads differently per agent",
        more: sentence(describeSpecViolationImpact(issue.problems[0]?.message ?? "")),
      };
    case "hidden-code":
      return {
        text: "Script hides its code",
        more: [
          { text: "Malicious skills do this. Do not run it" },
          { text: issue.problems[0]?.message ?? "", mono: true },
        ],
      };
    case "reported-source":
      return {
        text: "Source reported for malware",
        more: [{ text: "Do not use it until you have checked what it does" }],
      };
    case "home-path":
      return { text: "Uses a path that may not work here", more: sentence(issue.detail) };
    case "missing-skill":
      return {
        text:
          issue.problems.length === 1
            ? "Needs a skill that is not installed"
            : `Needs ${issue.problems.length} skills that are not installed`,
        more: issue.problems.map((problem) => ({ text: problem.message })),
      };
    case "lock-only":
      return {
        text:
          skill.deployments.length === 0 ? "Only in the lock file" : "Folder missing from a lock",
        more: [],
      };
  }
}

/** The short form of "an update is available". It names no source: a skill can have several
 * copies from different sources, and the update can belong to any of them. */
export function updateBrief(): IssueBrief {
  return { text: "New version available", more: [] };
}
