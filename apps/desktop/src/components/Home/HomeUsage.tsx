// ============================================================================
// HomeUsage - The usage review on Home's lead card: how many unused skills
// have a suggestion, a few of their names, and the button that opens them.
// With no suggestion it takes no room; the card's footer links to the rest.
// ============================================================================

import type { ReactNode } from "react";
import { ChevronRight, LoaderCircle } from "lucide-react";
import { agentDisplayName, formatCount, joinNames } from "@skill-studio/lib";
import { Button, cn } from "@skill-studio/ui";
import { requestUsageComparison } from "../../hooks/useStoreReports";
import { plural } from "./home-asks";

/** Names in the line under the heading; the rest is a number. */
const NAMES = 3;

interface HomeUsageProps {
  /** The unused skills with a suggestion. */
  names: string[];
  /** Every suggestion is to park. */
  onlyPark: boolean;
  /** The agents whose use makes a skill unused. */
  agents: string[];
  /** A first comparison is running, so no suggestion can show yet. */
  pending: boolean;
  refreshing: boolean;
  /** The comparison could not read everything, so Park is withheld. */
  paused: boolean;
  /** The review leads the card: nothing is broken, has a warning or an update. */
  alone: boolean;
  open: () => void;
  options: ReactNode;
}

export function HomeUsage({
  names,
  onlyPark,
  agents,
  pending,
  refreshing,
  paused,
  alone,
  open,
  options,
}: HomeUsageProps) {
  const border = !alone && "border-t border-border-subtle";
  const rest = names.length - NAMES;
  const shown = names.slice(0, NAMES);
  const whose = agents.length <= 2 ? joinNames(agents.map(agentDisplayName)) : "your agents";
  return (
    <>
      {names.length > 0 && (
        <section
          aria-label="Usage review"
          className={cn("flex items-center justify-between gap-4 px-4 py-3", border)}
        >
          <div className="min-w-0">
            <h2 className="text-heading font-semibold">
              {onlyPark
                ? `${plural(names.length, "skill")} worth parking`
                : `${plural(names.length, "unused skill")} to review`}
            </h2>
            <p className="mt-0.5 text-small text-pretty text-text-secondary">
              {joinNames(rest > 0 ? [...shown, `${formatCount(rest)} more`] : shown)}. Not used by{" "}
              {whose} in 30 days.
            </p>
          </div>
          <div className="flex shrink-0 items-center gap-2">
            <Button size="sm" variant={alone ? "default" : "outline"} onClick={open}>
              Review
              <ChevronRight aria-hidden />
            </Button>
            {options}
          </div>
        </section>
      )}
      {pending ? (
        <p
          role="status"
          className={cn("flex items-center gap-2 px-4 py-2 text-small text-text-secondary", border)}
        >
          <LoaderCircle aria-hidden className="size-3.5 motion-safe:animate-spin" />
          Checking which unused skills you can park…
        </p>
      ) : (
        paused && (
          <div
            role="status"
            className={cn(
              "flex items-center justify-between gap-3 px-4 py-2 text-small text-text-secondary",
              border,
            )}
          >
            <p className="min-w-0 text-pretty">
              No skill is suggested for parking, because some skills or their history could not be
              read.
            </p>
            <Button
              size="xs"
              variant="ghost"
              className="-mr-2"
              disabled={refreshing}
              onClick={requestUsageComparison}
            >
              {refreshing ? "Checking…" : "Try again"}
            </Button>
          </div>
        )
      )}
    </>
  );
}
