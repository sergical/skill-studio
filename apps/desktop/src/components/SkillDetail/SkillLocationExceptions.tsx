// ============================================================================
// SkillLocationExceptions - under the Global block of the Locations card: one
// line for each project where an agent has the global skill otherwise than
// everywhere else, and the settings file that says so.
// ============================================================================

import { agentDisplayName } from "@skill-studio/lib";
import type { AgentId, SkillException } from "@skill-studio/lib";
import { HarnessIcon } from "../ui/HarnessIcon";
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
