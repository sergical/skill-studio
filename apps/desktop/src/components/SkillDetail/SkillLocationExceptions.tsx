// ============================================================================
// SkillLocationExceptions - under the Global block of the Locations card, or
// under the first project of a skill that has no global copy: one
// line for each project where an agent has the global skill otherwise than
// everywhere else, and the settings file that says so, and for each agent
// whose app and terminal command differ.
// ============================================================================

import { useState } from "react";
import { Button } from "@skill-studio/ui";
import { distinctProjectNames } from "../../lib/skill-lifecycle-target";
import { agentDisplayName, copyProjectName, joinNames, worktreesLast } from "@skill-studio/lib";
import type { AgentId, SkillException } from "@skill-studio/lib";
import { HarnessIcon } from "../ui/HarnessIcon";
import { SelectControl } from "../ui/SelectControl";
import { SwitchControl } from "../ui/SwitchControl";
import type { LocationAction, ScopeGroup } from "./skill-location-status";
import { exceptionText } from "./skill-agent-off-model";

interface SkillLocationExceptionsProps {
  group: ScopeGroup;
  exceptions: SkillException[];
  onAction: (action: LocationAction) => Promise<boolean>;
}

export function SkillLocationExceptions({
  group,
  exceptions,
  onAction,
}: SkillLocationExceptionsProps) {
  if (exceptions.length === 0) return null;
  return (
    <ul aria-label="Where it differs" className="m-0 flex list-none flex-col gap-1 px-2 py-1">
      {exceptions.map((by) => {
        const text = exceptionText(agentDisplayName(by.agent), by);
        // SAFETY: the scan reads the settings of catalog agents only.
        const harness = by.agent as AgentId;
        // The agent's switch shows the app, so the terminal's setting is taken back here.
        const offInTerminal =
          by.app && by.file && group.isGlobal
            ? group.rows.find((row) => row.harness === harness)
            : undefined;
        return (
          <li
            key={`${by.agent}-${by.project}-${text}`}
            className="grid grid-cols-[24px_16px_minmax(0,1fr)] gap-x-2 text-small text-text-secondary"
          >
            <span className="col-start-2 flex h-lh items-center">
              <HarnessIcon harness={harness} size={14} />
            </span>
            <span className="wrap-anywhere">
              {text}{" "}
              {offInTerminal && (
                <Button
                  variant="link"
                  className="h-auto p-0 text-small"
                  onClick={() =>
                    void onAction({
                      kind: "turn-on-agent",
                      projectPath: null,
                      target: offInTerminal.lifecycleTarget,
                      agent: harness,
                      agentLabel: offInTerminal.harnessLabel,
                      plugin: null,
                    })
                  }
                >
                  Turn on in the terminal
                </Button>
              )}
            </span>
          </li>
        );
      })}
    </ul>
  );
}

interface HomeProjectSwitchesProps {
  group: ScopeGroup;
  groups: ScopeGroup[];
  projectFolders: string[];
  projectRepos: Record<string, string>;
  exceptions: SkillException[];
  onAction: (action: LocationAction) => Promise<boolean>;
}

/** The skill stays global. Only the chosen project's agent setting changes. */
export function HomeProjectSwitches({
  group,
  groups,
  projectFolders,
  projectRepos,
  exceptions,
  onAction,
}: HomeProjectSwitchesProps) {
  const [selected, setSelected] = useState("");
  // The setting is saved in the chosen folder, so a worktree is a choice of its own.
  const names = distinctProjectNames(worktreesLast(projectFolders, projectRepos));
  for (const folder of Object.keys(projectRepos)) {
    const name = copyProjectName({ project_path: folder, project_repo: projectRepos[folder] });
    if (name && names.has(folder)) names.set(folder, name);
  }
  const project = names.has(selected) ? selected : "";
  const local = groups.find((g) => g.projectPath === project);
  const readers = group.rows.filter(
    (r) =>
      r.kind !== "shared" &&
      r.kind !== "plugin" &&
      !r.leftBehindLive &&
      (r.switchOn || r.conditions.some((c) => c.agentSetting)),
  );
  if (!projectFolders.length || !readers.length) return null;
  const unsupported = new Set<string>();
  const reasons = new Set<string>();
  const agents = readers.flatMap((row) => {
    const agent = row.harness;
    const agentLabel = row.harnessLabel;
    if (agent !== "claude-code" && agent !== "opencode") {
      unsupported.add(agentLabel);
      return [];
    }
    if (
      local?.rows.some(
        (r) => r.harness === agent && r.kind !== "plugin" && !r.deployment?.symlink_is_broken,
      )
    ) {
      reasons.add(`For ${agentLabel}, use the switch on this project's copy.`);
      return [];
    }
    const shared = row.readsFrom ?? row.deployment ?? group.shared?.deployment;
    if (!shared || shared.symlink_is_broken) return [];
    const by = exceptions.find(
      (e) => e.agent === agent && e.project === project && !e.own_agents?.length,
    );
    if (by?.unread) {
      reasons.add(`Couldn't read ${agentLabel} settings for this project.`);
      return [];
    }
    return [{ agent, agentLabel, target: row.lifecycleTarget, shared, on: by?.on ?? row.switchOn }];
  });
  if (unsupported.size) {
    const list = joinNames(Array.from(unsupported));
    reasons.add(
      `${list} ${unsupported.size === 1 ? "has" : "have"} no setting for a global skill in just one project.`,
    );
  }
  const items = Array.from(names, ([value, label]) => ({ value, label }));
  return (
    <div className="flex flex-col gap-1 px-2 py-1">
      <SelectControl
        value={project}
        onValueChange={setSelected}
        items={items}
        ariaLabel="Change in one project"
        placeholder="Change in one project…"
      />
      {project && reasons.size > 0 && (
        <span className="pl-8 text-small text-text-secondary">{Array.from(reasons).join(" ")}</span>
      )}
      {project &&
        agents.map(({ agent, agentLabel, target, shared, on }) => {
          const base = { agent, agentLabel, target, projectPath: project, homeProject: project };
          const action: LocationAction = on
            ? { ...base, kind: "turn-off-agent", shared, scopeLabel: group.label }
            : { ...base, kind: "turn-on-agent", plugin: null };
          return (
            <div key={agent} className="flex h-9 items-center gap-2 pl-8 pr-12 text-body">
              <HarnessIcon harness={agent} size={16} />
              <span className="flex-1">{agentLabel}</span>
              <SwitchControl
                checked={on}
                ariaLabel={`${names.get(project)} · ${agentLabel} · global skill`}
                onCheckedChange={() => void onAction(action)}
              />
            </div>
          );
        })}
    </div>
  );
}
