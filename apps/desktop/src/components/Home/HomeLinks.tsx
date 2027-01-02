// ============================================================================
// HomeLinks - The two quiet rows under Home's lead card. This week says how
// often the agents used a skill and opens Activity; Agents names the agents
// the user keeps, says how many skills their skill lists cut, and opens Agents.
// ============================================================================

import type { ReactNode } from "react";
import { ChevronRight, LoaderCircle } from "lucide-react";
import { joinNames } from "@skill-studio/lib";
import { Button } from "@skill-studio/ui";
import { plural } from "./home-asks";

interface LinkRowProps {
  title: string;
  /** Opens the page that answers in full. */
  open: () => void;
  children: ReactNode;
}

function LinkRow({ title, open, children }: LinkRowProps) {
  return (
    <li className="col-span-full grid grid-cols-subgrid">
      <Button
        variant="ghost"
        className="col-span-full grid h-8 grid-cols-subgrid items-center justify-start px-2 text-left text-body font-normal transition-none"
        onClick={open}
      >
        <span className="font-semibold">{title}</span> {children}
        <ChevronRight aria-hidden className="text-text-tertiary" />
      </Button>
    </li>
  );
}

function Working({ children }: { children: ReactNode }) {
  return (
    <span role="status" className="flex items-center gap-1.5 text-small text-text-secondary">
      <LoaderCircle aria-hidden className="size-3.5 motion-safe:animate-spin" />
      {children}
    </span>
  );
}

interface HomeLinksProps {
  /** Uses in the last seven days; null when no kept agent has readable history. */
  uses: number | null;
  /** The agents whose history is being read now. */
  reading: string[];
  agents: string[];
  /** Skills that an agent's skill list cuts; null until the lists are read. */
  cut: number | null;
  /** The agents' skill lists could not be read. */
  listError: string | null;
  retryLists: () => void;
  openActivity: () => void;
  openAgents: () => void;
}

export function HomeLinks({
  uses,
  reading,
  agents,
  cut,
  listError,
  retryLists,
  openActivity,
  openAgents,
}: HomeLinksProps) {
  return (
    <>
      <ul
        aria-label="More about your skills"
        className="-mx-2 grid grid-cols-[minmax(4.5rem,auto)_minmax(0,1fr)_auto_auto] gap-x-4"
      >
        {(Boolean(uses) || reading.length > 0) && (
          <LinkRow title="This week" open={openActivity}>
            <span className="text-text-secondary tabular-nums">
              {uses ? plural(uses, "use") + (reading.length ? " so far" : "") : ""}
            </span>{" "}
            {reading.length > 0 ? (
              <Working>Reading {joinNames(reading)} history…</Working>
            ) : (
              <span />
            )}
          </LinkRow>
        )}
        <LinkRow title="Agents" open={openAgents}>
          <span className="truncate text-text-secondary">
            {agents.length ? joinNames(agents) : "None selected"}
          </span>{" "}
          {cut ? (
            <span className="justify-self-end text-small text-warning tabular-nums">
              {plural(cut, "skill")} cut from skill lists
            </span>
          ) : cut === null && !listError && agents.length > 0 && !reading.length ? (
            <Working>Reading skill lists…</Working>
          ) : (
            <span />
          )}
        </LinkRow>
      </ul>
      {listError && (
        <p role="alert" className="flex items-center gap-2 text-small text-error">
          Couldn’t read your agents’ skill lists.
          <Button variant="ghost" size="xs" onClick={retryLists}>
            Try again
          </Button>
        </p>
      )}
    </>
  );
}
