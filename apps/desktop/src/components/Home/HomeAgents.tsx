// ============================================================================
// HomeAgents - One row per set-up agent: what it sees, what its skill list
// cuts and its uses this week; each opens its What it sees tab. The agents
// not set up share one line.
// ============================================================================

import type { ReactNode } from "react";
import { agentDisplayName, formatCount, joinNames } from "@skill-studio/lib";
import { Button } from "@skill-studio/ui";
import { PageSection } from "../Shell/PageSection";
import { HarnessIcon, harnessIdFromLabel } from "../ui/HarnessIcon";
import type { HomeAgent } from "./home-agents";
import { HomeTip, HomeTipScope } from "./HomeTip";

interface HomeAgentsProps {
  agents: HomeAgent[];
  missing: { id: string; label: string }[];
  /** One agent's uses would repeat the week's total, so rows show uses only for two or more. */
  showUses: boolean;
  /** Shown above the rows: why the agents' skill lists could not be read, with a way to retry. */
  error?: ReactNode;
  open: (agent: string) => void;
}

export function HomeAgents({ agents, missing, showUses, error, open }: HomeAgentsProps) {
  return (
    <PageSection title="Agents" meta={showUses && agents.length > 0 ? "Uses this week" : undefined}>
      {error}
      <HomeTipScope place="row">
        <ul
          aria-label="Agents"
          className="-mx-2 grid grid-cols-[auto_minmax(0,1fr)_auto] gap-x-4 empty:hidden"
        >
          {agents.map((agent) => {
            const icon = harnessIdFromLabel(agent.label);
            const cut = [
              agent.shortened?.length ? `${formatCount(agent.shortened.length)} shortened` : "",
              agent.nameOnly?.length ? `${formatCount(agent.nameOnly.length)} name only` : "",
              agent.notListed?.length ? `${formatCount(agent.notListed.length)} not listed` : "",
            ].filter(Boolean);
            return (
              <li key={agent.id} className="col-span-3 grid grid-cols-subgrid">
                {/* A row has no room to say twice per agent what could not be measured, so it
                    shows what was counted and its tooltip names the rest. */}
                <HomeTip
                  lines={() => [
                    ...(agent.noEstimate
                      ? [{ text: "No estimate of what fits its skill list" }]
                      : []),
                    ...(agent.historyNote ? [{ text: agent.historyNote }] : []),
                  ]}
                >
                  <Button
                    variant="ghost"
                    className="col-span-3 grid h-auto min-h-8 grid-cols-subgrid items-center justify-start gap-x-4 gap-y-0 px-2 py-1 text-left text-body font-normal whitespace-normal transition-none"
                    onClick={() => open(agent.id)}
                  >
                    <span className="flex items-center gap-2 whitespace-nowrap">
                      {icon && (
                        <span className="flex text-text-secondary">
                          <HarnessIcon harness={icon} size={14} />
                        </span>
                      )}
                      {agentDisplayName(agent.id)}
                      {agent.historyNote && <span className="sr-only">, {agent.historyNote}</span>}
                    </span>{" "}
                    <span className="flex flex-wrap gap-x-3 text-small text-text-secondary tabular-nums">
                      <span className="whitespace-nowrap">
                        {agent.sees === null ? "–" : formatCount(agent.sees)} {agent.seesUnit}
                        {agent.noEstimate && <span className="sr-only">. No estimate</span>}
                      </span>
                      {cut.map((part) => (
                        <span key={part} className="whitespace-nowrap text-warning">
                          <span className="sr-only">, </span>
                          {part}
                        </span>
                      ))}
                    </span>{" "}
                    {showUses ? (
                      <span className="text-right text-small text-text-secondary tabular-nums">
                        {agent.uses === null ? (
                          <span aria-hidden>–</span>
                        ) : (
                          <>
                            {formatCount(agent.uses)}
                            <span className="sr-only"> {agent.uses === 1 ? "use" : "uses"}</span>
                          </>
                        )}
                      </span>
                    ) : (
                      <span />
                    )}
                  </Button>
                </HomeTip>
              </li>
            );
          })}
        </ul>
      </HomeTipScope>
      {missing.length > 0 && (
        <p className="mt-2 text-caption text-pretty text-text-tertiary">
          Not selected for Home: {joinNames(missing.map((row) => agentDisplayName(row.id)))}
        </p>
      )}
    </PageSection>
  );
}
