// ============================================================================
// issue-brief - What is wrong with a skill in a few words, for a row that has
// room for one short line: Home's Needs attention list and the Skills list.
// `what` fits the Skills list's reason column at 900x600 (27 letters). One wording per
// problem, so every short form says the same thing. The text never repeats
// the state word shown beside it ("Broken"), and never holds an absolute
// path. `more` is the one fact the line leaves out, for the row's tooltip.
// ============================================================================

import type { HealthIssue, HealthIssueKind } from "./skill-health";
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
  /** What is wrong, in a few words: "Copy differs". */
  what: string;
  /** `what` and where: "Copy differs · OpenCode". */
  text: string;
  /** What tells one skill from the next under `ISSUE_KIND_TITLE`, where `what` is said already:
   * "OpenCode copy". */
  which?: string;
  /** What the text leaves out: a path from the home folder, or what the problem causes. */
  more: BriefLine[];
}

const agentFolder = (deployment: Deployment): string =>
  deployment.agent === "shared" ? "Universal folder" : deployment.agent;

/** Where a copy is, without the "Global" every global copy shares: "OpenCode",
 * "Universal folder", "acme-dashboard · Codex". */
function place(deployment: Deployment): string {
  const agent = agentFolder(deployment);
  const project =
    deployment.scope === "project" && deployment.project_path
      ? deployment.project_path.split("/").filter(Boolean).pop()
      : undefined;
  return project ? `${project} · ${agent}` : agent;
}

const sentence = (text: string): BriefLine[] => (text ? [{ text }] : []);

const brief = (what: string, more: BriefLine[], where?: string): IssueBrief => ({
  what,
  text: where ? `${what} · ${where}` : what,
  more,
});

/** One kind of problem as the title of the rows that have it. */
export const ISSUE_KIND_TITLE = {
  "hidden-code": "Scripts hide their code",
  "reported-source": "Source reported for malware",
  "parked-but-reinstalled": "Parked copies left behind",
  "linked-root": "Whole folder is linked",
  duplicate: "Copies differ",
  "broken-symlink": "Links point nowhere",
  "spec-violation": "No readable description",
  "spec-warning": "Loads differently per agent",
  "missing-skill": "Need a missing skill",
  "home-path": "Path may not work here",
  "lock-only": "Folder is missing",
} as const satisfies Record<HealthIssueKind, string>;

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
      if (!first) return brief("Link points nowhere", []);
      if (broken.length > 1) return brief(`${broken.length} links point nowhere`, []);
      const target = homeRelativePath(first.symlink_target ?? first.path);
      return brief(
        "Link points nowhere",
        [{ text: "Missing folder" }, { text: target, mono: true }],
        place(first),
      );
    }
    case "duplicate": {
      const drifting = issue.problems.flatMap((problem) => copy(problem.copy) ?? []);
      const reference = copy(issue.problems[0]?.other_copy);
      const more = sentence(reference ? `Compared with the copy in ${place(reference)}` : "");
      if (drifting.length !== 1) {
        const what = `${drifting.length} copies differ`;
        return { ...brief(what, more), which: what };
      }
      const which = `${agentFolder(drifting[0])} copy`;
      return { ...brief("Copy differs", more, place(drifting[0])), which };
    }
    case "linked-root": {
      const agent = issue.harnessLabel ?? "An agent";
      return brief(
        "Whole folder is linked",
        [{ text: `Skills can’t be turned off for ${agent} one at a time` }],
        agent,
      );
    }
    case "parked-but-reinstalled":
      return brief("Parked copy left behind", [{ text: "A live copy is back in the same folder" }]);
    case "spec-violation":
      return brief(
        "No readable description",
        sentence(describeSpecViolationImpact(issue.problems[0]?.message ?? "")),
      );
    case "spec-warning":
      return brief(
        "Loads differently per agent",
        sentence(describeSpecViolationImpact(issue.problems[0]?.message ?? "")),
      );
    case "hidden-code":
      return brief("Script hides its code", [
        { text: "Malicious skills do this. Do not run it" },
        { text: issue.problems[0]?.message ?? "", mono: true },
      ]);
    case "reported-source":
      return brief("Source reported for malware", [
        { text: "Do not use it until you have checked what it does" },
      ]);
    case "home-path":
      return brief("Path may not work here", sentence(issue.detail));
    case "missing-skill":
      return brief(
        issue.problems.length === 1
          ? "Needs a missing skill"
          : `Needs ${issue.problems.length} missing skills`,
        issue.problems.map((problem) => ({ text: problem.message })),
      );
    case "lock-only":
      return brief(
        "Folder is missing",
        sentence(
          skill.deployments.length === 0
            ? "Only a lock file lists it"
            : "A lock file lists a copy that is not there",
        ),
      );
  }
}

/** The short form of "an update is available". It names no source: a skill can have several
 * copies from different sources, and the update can belong to any of them. */
export function updateBrief(): IssueBrief {
  return brief("New version available", []);
}
