// ============================================================================
// Skill Studio - skill-health tests
// ============================================================================

import { describe, expect, it } from "vitest";
import {
  deploymentWithSpecViolations,
  specViolationSeverity,
  HEALTH_ISSUE_KIND_LABEL,
  HEALTH_ISSUE_KIND_ORDER,
  isBlockingSpecViolation,
} from "./skill-health";
import type { Deployment, InstalledSkill } from "./skill-types";

/** Minimal `Deployment` fixture, overridable per test. */
function fixtureDeployment(overrides: Partial<Deployment> = {}): Deployment {
  return {
    agent: "shared",
    scope: "global",
    path: "/home/.agents/skills/agent-browser",
    is_symlink: false,
    symlink_is_broken: false,
    content_hash: "abc",
    disabled: false,
    spec_violations: [],
    ...overrides,
  };
}

/** Minimal `InstalledSkill` fixture, overridable per test. */
function fixtureSkill(overrides: Partial<InstalledSkill> = {}): InstalledSkill {
  return {
    name: "agent-browser",
    source: "getsentry/agent-browser",
    source_type: "github",
    installed_at: "2026-01-01T00:00:00Z",
    has_update: false,
    source_kind: "dotagents",
    deployments: [],
    has_spec: false,
    spec_violations: [],
    skill_md_tokens: 0,
    description_tokens: 0,
    folder_bytes: 0,
    file_count: 0,
    content_hash: "",
    content_hashes: [],
    frontmatter_fields: {},
    folder_truncated: false,
    parked: false,
    invocation: "both",
    ...overrides,
    update_owner_ids: overrides.update_owner_ids ?? [],
  };
}

const NAME_FORMAT =
  'name "Bad Name" must be 1-64 lowercase a-z0-9 characters and hyphens, with no leading, trailing, or consecutive hyphens';
const NAME_MISMATCH = 'name "other-name" does not match its directory name "agent-browser"';

describe("specViolationSeverity", () => {
  it.each([
    "missing required frontmatter field: description",
    "invalid YAML frontmatter at line 3, column 5: bad indent",
    // Bad indentation gives the colon's parser message, without the scanner's quotable note.
    "invalid YAML frontmatter at line 3, column 14: mapping values are not allowed in this context",
  ])("rates %s an error, because no agent gets the description", (violation) => {
    expect(specViolationSeverity(violation)).toBe("error");
  });

  it.each([
    NAME_MISMATCH,
    "conflicting invocation keys",
    "missing required frontmatter field: name",
    "invalid YAML frontmatter at line 3, column 25: mapping values are not allowed in this context (unquoted colon in a value)",
  ])(
    "rates %s a warning, because agents disagree but most load it with its description",
    (violation) => {
      expect(specViolationSeverity(violation)).toBe("warning");
    },
  );

  it.each([
    NAME_FORMAT,
    "description exceeds 1024 characters",
    "compatibility exceeds 500 characters",
    "SKILL.md exceeds recommended 500 lines",
  ])("rates %s a note, because every agent loads it unchanged", (violation) => {
    expect(specViolationSeverity(violation)).toBe("note");
  });

  it("rates an unrecognised message a warning, so a new Rust message is never ignored", () => {
    expect(specViolationSeverity("something new from the validator")).toBe("warning");
  });

  it("blocks only on errors, so a name mismatch does not turn a skill red", () => {
    expect(isBlockingSpecViolation("missing required frontmatter field: description")).toBe(true);
    expect(isBlockingSpecViolation(NAME_MISMATCH)).toBe(false);
    expect(isBlockingSpecViolation(NAME_FORMAT)).toBe(false);
  });
});

describe("HEALTH_ISSUE_KIND_ORDER", () => {
  it("ranks every health issue kind exactly once, or a new kind sorts unpredictably on Home", () => {
    const kinds = Object.keys(HEALTH_ISSUE_KIND_LABEL);
    expect(new Set(HEALTH_ISSUE_KIND_ORDER).size).toBe(HEALTH_ISSUE_KIND_ORDER.length);
    expect([...HEALTH_ISSUE_KIND_ORDER].sort()).toEqual([...kinds].sort());
  });
});

describe("deploymentWithSpecViolations", () => {
  const WARNING = "description exceeds 1024 characters";
  const ERROR = "missing required frontmatter field: description";
  const NOTE = WARNING;
  const MISMATCH = 'name "other" does not match its directory name "find-bugs"';
  const plugin = {
    name: "p",
    version: null,
    harness: "Claude Code",
    marketplace: "m",
    id: "p@m",
  };

  it("a_blocking_copy_beats_an_earlier_warning_only_copy_or_the_error_stays_hidden", () => {
    const skill = fixtureSkill({
      deployments: [
        fixtureDeployment({ path: "/a", spec_violations: [WARNING] }),
        fixtureDeployment({ path: "/b", spec_violations: [ERROR] }),
      ],
    });
    expect(deploymentWithSpecViolations(skill)?.path).toBe("/b");
  });

  it("a_warning_copy_beats_an_earlier_note_only_copy_or_the_page_opens_a_copy_with_nothing_to_act_on", () => {
    const skill = fixtureSkill({
      deployments: [
        fixtureDeployment({ path: "/a", spec_violations: [NOTE] }),
        fixtureDeployment({ path: "/b", spec_violations: [MISMATCH] }),
      ],
    });
    expect(deploymentWithSpecViolations(skill)?.path).toBe("/b");
  });

  it("a_warning_severity_request_skips_an_earlier_errored_copy_for_the_warning_copy_or_the_spec_warning_row_opens_the_wrong_copy", () => {
    const skill = fixtureSkill({
      deployments: [
        fixtureDeployment({ path: "/a", spec_violations: [ERROR] }),
        fixtureDeployment({ path: "/b", spec_violations: [MISMATCH] }),
      ],
    });
    expect(deploymentWithSpecViolations(skill)?.path).toBe("/a");
    expect(deploymentWithSpecViolations(skill, "warning")?.path).toBe("/b");
  });

  it("a_skill_with_no_violations_returns_undefined_so_callers_keep_their_default", () => {
    const skill = fixtureSkill({ deployments: [fixtureDeployment()] });
    expect(deploymentWithSpecViolations(skill)).toBeUndefined();
  });

  it("an_own_copy_with_a_warning_beats_a_plugin_copy_with_an_error_or_the_page_opens_a_read_only_file", () => {
    const skill = fixtureSkill({
      deployments: [
        fixtureDeployment({ path: "/plugin", spec_violations: [ERROR], plugin }),
        fixtureDeployment({ path: "/own", spec_violations: [WARNING] }),
      ],
    });
    expect(deploymentWithSpecViolations(skill)?.path).toBe("/own");
  });

  it("a_clean_own_copy_and_an_errored_plugin_copy_return_undefined_because_the_problem_is_not_the_users_to_fix", () => {
    const skill = fixtureSkill({
      deployments: [
        fixtureDeployment({ path: "/plugin", spec_violations: [ERROR], plugin }),
        fixtureDeployment({ path: "/own" }),
      ],
    });
    expect(deploymentWithSpecViolations(skill)).toBeUndefined();
  });

  it("a_plugin_only_skill_returns_its_errored_plugin_copy", () => {
    const skill = fixtureSkill({
      deployments: [fixtureDeployment({ path: "/plugin", spec_violations: [ERROR], plugin })],
    });
    expect(deploymentWithSpecViolations(skill)?.path).toBe("/plugin");
  });

  it("an_editable_copy_beats_a_symlink_copy_when_both_have_the_same_violation", () => {
    const skill = fixtureSkill({
      deployments: [
        fixtureDeployment({ path: "/link", is_symlink: true, spec_violations: [ERROR] }),
        fixtureDeployment({ path: "/physical", spec_violations: [ERROR] }),
      ],
    });
    expect(deploymentWithSpecViolations(skill)?.path).toBe("/physical");
  });

  it("a_skill_whose_only_own_copy_is_a_broken_symlink_returns_undefined_instead_of_a_plugin_copy", () => {
    const skill = fixtureSkill({
      deployments: [
        fixtureDeployment({ path: "/plugin", spec_violations: [ERROR], plugin }),
        fixtureDeployment({ path: "/broken", symlink_is_broken: true }),
      ],
    });
    expect(deploymentWithSpecViolations(skill)).toBeUndefined();
  });

  it("a_broken_symlink_never_wins_on_its_violations_alone", () => {
    const skill = fixtureSkill({
      deployments: [
        fixtureDeployment({ path: "/broken", symlink_is_broken: true, spec_violations: [ERROR] }),
      ],
    });
    expect(deploymentWithSpecViolations(skill)).toBeUndefined();
  });
});
