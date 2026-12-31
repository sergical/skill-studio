// ============================================================================
// SkillLocationExceptions - under the Global block of the Locations card: one
// line for each project where an agent has the global skill otherwise than
// everywhere else, and the settings file that says so.
// ============================================================================

import { useState } from "react";
import { distinctProjectNames } from "../../lib/skill-lifecycle-target";
import { agentDisplayName } from "@skill-studio/lib";
import type { AgentId, SkillException } from "@skill-studio/lib";
import { HarnessIcon } from "../ui/HarnessIcon";
import { SelectControl } from "../ui/SelectControl";
import { SwitchControl } from "../ui/SwitchControl";
import type { LocationAction, ScopeGroup } from "./skill-location-status";
import { exceptionText } from "./skill-agent-off-model";

export function SkillLocationExceptions({ exceptions }: { exceptions: SkillException[] }) {
  if (exceptions.length === 0) return null;
  return (
    <ul aria-label="Different in a project" className="m-0 flex list-none flex-col gap-1 px-2 py-1">
      {exceptions.map((by) => {
        const text = exceptionText(agentDisplayName(by.agent), by);
        // SAFETY: the scan reads the settings of catalog agents only.
        const harness = by.agent as AgentId;
        return (
          <li
            key={`${by.agent}-${by.project}-${text}`}
            className="grid grid-cols-[24px_16px_minmax(0,1fr)] gap-x-2 text-small text-text-secondary"
          >
            <span className="col-start-2 flex h-lh items-center">
              <HarnessIcon harness={harness} size={14} />
            </span>
            <span className="wrap-anywhere">{text}</span>
          </li>
        );
      })}
    </ul>
  );
}

interface HomeProjectSwitchesProps {
  group: ScopeGroup;
  projects: string[];
  exceptions: SkillException[];
  onAction: (action: LocationAction) => Promise<boolean>;
}

/** The skill stays global. Only the chosen project's agent setting changes. */
export function HomeProjectSwitches({
  group,
  projects,
  exceptions,
  onAction,
}: HomeProjectSwitchesProps) {
  const [selected, setSelected] = useState("");
  const names = distinctProjectNames(projects);
  const project = names.has(selected) ? selected : "";
  const agents = (["claude-code", "opencode"] as const).flatMap((agent) => {
    const row = group.rows.find(
      (r) =>
        r.harness === agent &&
        r.kind !== "plugin" &&
        !r.leftBehindLive &&
        (r.switchOn || r.conditions.some((c) => c.agentSetting)),
    );
    const shared = row?.readsFrom ?? row?.deployment ?? group.shared?.deployment;
    if (
      !row ||
      !shared ||
      (shared.disabled && !row.conditions.some((c) => c.agentSetting)) ||
      shared.symlink_is_broken
    )
      return [];
    const by = exceptions.find(
      (e) => e.agent === agent && e.project === project && !e.own_agents?.length,
    );
    if (by?.own_copy || by?.unread) return [];
    return [
      {
        agent,
        agentLabel: row.harnessLabel,
        target: row.lifecycleTarget,
        shared,
        on: by?.on ?? row.switchOn,
      },
    ];
  });
  if (!projects.length || (!agents.length && !project)) return null;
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
      {project && !agents.length && (
        <span className="text-small text-text-secondary">
          No global switch is available in this project.
        </span>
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
