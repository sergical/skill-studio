// ============================================================================
// Skill Studio - skill-coverage tests
// ============================================================================

import * as fc from "fast-check";
import { describe, expect, it } from "vitest";
import {
  AGENT_MATRIX_LABELS,
  agentMatrix,
  agentIdFromDeploymentLabel,
  deploymentLabelFromAgentId,
  pickCompareDefaults,
  resolveCompareSelection,
  skillReadByAgent,
  skillVisibleToAgent,
} from "./skill-coverage";
import { INSTALL_HARNESSES } from "./skill-install-destination";
import type { Deployment, InstalledSkill } from "./skill-types";

function fixtureDeployment(overrides: Partial<Deployment> = {}): Deployment {
  return {
    agent: "Claude Code",
    scope: "global",
    path: "/home/.claude/skills/find-bugs",
    is_symlink: false,
    symlink_is_broken: false,
    content_hash: "abc",
    disabled: false,
    ...overrides,
  };
}

function fixtureSkill(overrides: Partial<InstalledSkill> = {}): InstalledSkill {
  return {
    name: "find-bugs",
    source: "getsentry/find-bugs",
    source_type: "github",
    installed_at: "2026-01-01T00:00:00Z",
    has_update: false,
    source_kind: "dotagents",
    deployments: [fixtureDeployment()],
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

describe("pickCompareDefaults", () => {
  it("picks the strict-majority copy as the left side", () => {
    const majority1 = fixtureDeployment({ agent: "shared", content_hash: "aaa" });
    const majority2 = fixtureDeployment({ agent: "Claude Code", content_hash: "aaa" });
    const minority = fixtureDeployment({ agent: "Grok Build", content_hash: "bbb" });
    const { left, right } = pickCompareDefaults([majority1, majority2, minority]);
    expect(left).toBe(majority1);
    expect(right).toBe(minority);
  });

  it("falls back to the first candidate with no strict majority", () => {
    const first = fixtureDeployment({ agent: "shared", content_hash: "aaa" });
    const second = fixtureDeployment({ agent: "Grok Build", content_hash: "bbb" });
    const { left, right } = pickCompareDefaults([first, second]);
    expect(left).toBe(first);
    expect(right).toBe(second);
  });

  it("returns undefined for both sides with no candidates", () => {
    expect(pickCompareDefaults([])).toEqual({ left: undefined, right: undefined });
  });
});

describe("resolveCompareSelection", () => {
  it("keeps the current selection when it is still a candidate", () => {
    const kept = fixtureDeployment({ path: "/home/.claude/skills/find-bugs" });
    const other = fixtureDeployment({ agent: "Codex", path: "/home/.codex/skills/find-bugs" });
    expect(resolveCompareSelection(kept.path, [kept, other], other.path)).toBe(kept.path);
  });

  it("falls back to the default pick when the current selection no longer exists", () => {
    const remaining = fixtureDeployment({ agent: "Codex", path: "/home/.codex/skills/find-bugs" });
    expect(
      resolveCompareSelection("/home/.claude/skills/find-bugs", [remaining], remaining.path),
    ).toBe(remaining.path);
  });
});

describe("agent label <-> id", () => {
  it("round-trips every first-class agent label through its id, or a chip and its filter name different agents", () => {
    for (const label of AGENT_MATRIX_LABELS) {
      const id = agentIdFromDeploymentLabel(label);
      expect(id, label).not.toBeNull();
      expect(deploymentLabelFromAgentId(id ?? ""), label).toBe(label);
    }
  });

  it("round-trips every installable harness id through its label", () => {
    for (const { id } of INSTALL_HARNESSES) {
      expect(agentIdFromDeploymentLabel(deploymentLabelFromAgentId(id)), id).toBe(id);
    }
  });

  it("maps an unknown label to no agent and shows an unknown id as itself", () => {
    const known = new Set<string>([...AGENT_MATRIX_LABELS, "shared"]);
    const knownIds = new Set<string>(INSTALL_HARNESSES.map((h) => h.id));
    return fc.assert(
      fc.property(fc.string(), (text) => {
        if (!known.has(text)) expect(agentIdFromDeploymentLabel(text)).toBeNull();
        if (!knownIds.has(text)) expect(deploymentLabelFromAgentId(text)).toBe(text);
      }),
    );
  });
});

describe("another agent's folder", () => {
  const claudeCopy = {
    agent: "Claude Code",
    path: "/home/.claude/skills/find-bugs",
  } as const;

  it("counts_out_only_the_reader_that_has_the_copy_off_or_its_icon_filter_and_grid_stay_on", () => {
    const skill = fixtureSkill({
      deployments: [
        fixtureDeployment({ ...claudeCopy, disabled_readers: ["grok-build"] }),
        // Grok Build's own copy, which the same setting hides by name.
        fixtureDeployment({
          agent: "Grok Build",
          path: "/home/.grok/skills/find-bugs",
          disabled: true,
          disabled_by: "grok-config",
        }),
      ],
    });

    expect(skillReadByAgent(skill, "grok-build")).toBe("none");
    expect(agentMatrix([skill])[0]?.cells["Grok Build"].state).toBe("none");
    expect(skillReadByAgent(skill, "opencode")).toBe("cross");
    expect(skillReadByAgent(skill, "claude-code")).toBe("own");
  });

  it("keeps_the_other_readers_of_a_copy_its_own_agent_has_off_or_the_app_says_nobody_reads_it", () => {
    const skill = fixtureSkill({
      deployments: [
        fixtureDeployment({ ...claudeCopy, disabled: true, disabled_by: "claude-skill-overrides" }),
      ],
    });

    expect(skillReadByAgent(skill, "claude-code")).toBe("none");
    expect(skillReadByAgent(skill, "grok-build")).toBe("cross");
  });
});

describe("disabled shared-root readers", () => {
  it("reports a disabled reader as not visible in the coverage matrix", () => {
    const skill = fixtureSkill({
      deployments: [
        fixtureDeployment({
          agent: "shared",
          path: "/home/.agents/skills/find-bugs",
          disabled_readers: ["opencode"],
        }),
      ],
    });

    expect(skillVisibleToAgent(skill, "opencode")).toBe("none");
    expect(skillVisibleToAgent(skill, "codex")).toBe("shared");
    expect(agentMatrix([skill])[0]?.cells.OpenCode.state).toBe("none");
    expect(agentMatrix([skill])[0]?.cells.Codex.state).toBe("shared");
  });

  it("prefers a healthy own deployment over a disabled shared-root reader", () => {
    const skill = fixtureSkill({
      deployments: [
        fixtureDeployment({
          agent: "shared",
          path: "/home/.agents/skills/find-bugs",
          disabled_readers: ["opencode"],
        }),
        fixtureDeployment({
          agent: "OpenCode",
          path: "/home/.config/opencode/skills/find-bugs",
        }),
      ],
    });

    expect(skillVisibleToAgent(skill, "opencode")).toBe("own");
    expect(agentMatrix([skill])[0]?.cells.OpenCode.state).toBe("own");
  });
});
