// ============================================================================
// Skill Studio - skill-agent-off-model tests
// ============================================================================

import { describe, expect, it } from "vitest";
import {
  perSkillLinkDeployment,
  realCopyDeployment,
  universalDeployment,
} from "../../dev/harness/scanned-deployment";
import type { Deployment } from "@skill-studio/lib";
import { skill } from "../../dev/harness/skill-fixture";
import { buildScopeGroups, turnOnActionFor } from "./skill-location-status";
import { turnOffActionFor } from "./skill-agent-off-model";

const UNIVERSAL = "/home/.agents/skills/find-bugs";

function sharedWithClaudeLink() {
  return skill({
    name: "find-bugs",
    deployments: [
      universalDeployment({ universalPath: UNIVERSAL }),
      perSkillLinkDeployment({
        agent: "Claude Code",
        path: "/home/.claude/skills/find-bugs",
        universalPath: UNIVERSAL,
      }),
    ],
  });
}

function actionsByAgent(installed: ReturnType<typeof skill>) {
  const [global] = buildScopeGroups(installed);
  const rows = [...(global.shared ? [global.shared] : []), ...global.rows, ...global.parked];
  return Object.fromEntries(
    rows.map((row) => [`${row.kind}:${row.harness}`, turnOffActionFor(global, row)]),
  );
}

describe("turn off for one agent: which rows offer it", () => {
  it("reader_and_link_rows_under_a_live_shared_folder_offer_it_with_the_shared_target_or_the_split_would_run_on_the_link", () => {
    const actions = actionsByAgent(sharedWithClaudeLink());

    expect(actions["link:claude-code"]).toMatchObject({
      kind: "turn-off-agent",
      agent: "claude-code",
      agentLabel: "Claude Code",
      projectPath: null,
    });
    expect(actions["reader:codex"]).toMatchObject({ kind: "turn-off-agent", agent: "codex" });
    const sharedId = buildScopeGroups(sharedWithClaudeLink())[0].shared?.deployment?.id;
    const link = actions["link:claude-code"];
    expect(link?.kind === "turn-off-agent" ? link.target.deployment_id : null).toBe(sharedId);
  });

  it("the_shared_folder_row_has_no_turn_off_for_agent_or_the_control_would_mean_every_agent", () => {
    expect(actionsByAgent(sharedWithClaudeLink())["shared:shared"]).toBeNull();
  });

  it("an_agents_own_copy_or_link_from_elsewhere_offers_it_for_that_copy_or_the_app_parks_one_that_other_agents_read", () => {
    const project = { scope: "project", project_path: "/home/app" } as const;
    const claude = realCopyDeployment({
      agent: "Claude Code",
      path: "/home/app/.claude/skills/find-bugs",
      ...project,
    });
    const pi = perSkillLinkDeployment({
      agent: "pi",
      path: "/home/app/.pi/skills/find-bugs",
      universalPath: "/home/dotfiles/find-bugs",
      ...project,
    });

    const shared = universalDeployment({
      universalPath: "/home/app/.agents/skills/find-bugs",
      ...project,
    });

    const actions = actionsByAgent(skill({ name: "find-bugs", deployments: [shared, claude, pi] }));

    expect(actions["copy:claude-code"]).toMatchObject({ target: { deployment_id: claude.id } });
    expect(actions["link:pi"]).toMatchObject({ target: { deployment_id: pi.id } });
    expect(actions["reader:codex"]).toMatchObject({ target: { deployment_id: shared.id } });
  });

  it("a_parked_shared_folder_offers_nothing_or_the_user_could_turn_off_an_agent_for_a_skill_that_is_already_off", () => {
    const installed = skill({
      name: "find-bugs",
      deployments: [
        universalDeployment({ universalPath: UNIVERSAL }, { disabled: true }),
        perSkillLinkDeployment({
          agent: "Claude Code",
          path: "/home/.claude/skills/find-bugs",
          universalPath: UNIVERSAL,
        }),
      ],
    });

    expect(actionsByAgent(installed)["link:claude-code"]).toBeNull();
  });

  it("a_reader_hidden_by_its_own_settings_has_no_turn_off_while_other_readers_keep_theirs_or_a_split_would_switch_the_hidden_one_back_on", () => {
    const installed = skill({
      name: "find-bugs",
      deployments: [
        universalDeployment({ universalPath: UNIVERSAL }, { disabled_readers: ["codex"] }),
        perSkillLinkDeployment({
          agent: "Claude Code",
          path: "/home/.claude/skills/find-bugs",
          universalPath: UNIVERSAL,
        }),
      ],
    });

    const actions = actionsByAgent(installed);

    expect(actions["reader:codex"]).toBeNull();
    expect(actions["link:claude-code"]).toMatchObject({ kind: "turn-off-agent" });
  });

  it("readers_of_claude_codes_folder_get_a_switch_where_they_have_a_setting_or_the_page_hides_who_reads_it", () => {
    const only = (extra: Partial<Deployment> = {}) =>
      skill({
        name: "find-bugs",
        deployments: [
          realCopyDeployment(
            { agent: "Claude Code", path: "/home/.claude/skills/find-bugs" },
            extra,
          ),
        ],
      });
    const actions = actionsByAgent(only());
    const copyId = only().deployments[0].id;

    expect(actions["reader:grok-build"]).toMatchObject({
      agent: "grok-build",
      target: { deployment_id: copyId },
    });
    expect(actions["reader:opencode"]).toMatchObject({ agent: "opencode" });
    // Cursor has no setting for one skill, so its row shows it on with no way to change it.
    expect(actions).toHaveProperty("reader:cursor", null);

    const [off] = buildScopeGroups(only({ disabled_readers: ["grok-build"] }));
    const grok = off.rows.find((row) => row.harness === "grok-build")!;
    expect(grok.switchOn).toBe(false);
    expect(turnOnActionFor(grok, null)).toMatchObject({
      kind: "turn-on-agent",
      agent: "grok-build",
      target: { deployment_id: copyId },
    });
    expect(off.rows.find((row) => row.harness === "opencode")?.switchOn).toBe(true);
  });
});
