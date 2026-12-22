// ============================================================================
// HomeWeek - This week's uses: the total and a bar per day, opening Activity,
// then the skills used most in those days, each opening its page. Without
// readable history, says so and what fills it.
// ============================================================================

import { useRef } from "react";
import { formatCount, joinNames } from "@skill-studio/lib";
import { Button, cn } from "@skill-studio/ui";
import { PageSection } from "../Shell/PageSection";
import { plural } from "./home-asks";
import { HomeTip, HomeTipScope } from "./HomeTip";
import { isClipped } from "./is-clipped";

/** The ref of the row to return to after its skill's page closes. */
const focusRow = (row: HTMLElement | null) => row?.focus();

interface Days {
  total: number[];
  /** One letter per day, for the axis. */
  labels: string[];
  /** The day's full name, for its tooltip. */
  names: string[];
}

function WeekBars({ days }: { days: Days }) {
  const max = Math.max(1, ...days.total);
  const last = days.total.length - 1;
  return (
    <span className="flex" aria-hidden>
      {days.total.map((uses, i) => (
        // Each day is a full-height column, so the pointer can land on a day with no bar. The
        // columns touch (px-0.5, no gap): a sweep along the week never leaves a tooltip.
        <HomeTip key={i} lines={() => [{ text: `${days.names[i]} · ${plural(uses, "use")}` }]}>
          <span className="flex flex-col items-center gap-1 px-0.5">
            <span className="flex h-8 w-3 items-end">
              <span
                className={cn("w-full rounded-[2px]", i === last ? "bg-data" : "bg-data/40")}
                style={{ height: `${uses ? Math.max(12, (uses / max) * 100) : 6}%` }}
              />
            </span>
            <span
              className={cn(
                "text-caption leading-none",
                i === last ? "text-text-secondary" : "text-text-tertiary",
              )}
            >
              {days.labels[i]}
            </span>
          </span>
        </HomeTip>
      ))}
    </span>
  );
}

function UsedRow({
  row,
  share,
  takeFocus,
  open,
}: {
  row: { name: string; uses: number };
  /** This skill's uses as a part of the most used skill's, 0 to 1. */
  share: number;
  takeFocus: boolean;
  open: () => void;
}) {
  const name = useRef<HTMLSpanElement>(null);
  return (
    <li className="col-span-3 grid grid-cols-subgrid">
      <HomeTip lines={() => (isClipped(name.current) ? [{ text: row.name, oneLine: true }] : [])}>
        <Button
          variant="ghost"
          className="col-span-3 grid h-8 grid-cols-subgrid items-center justify-start gap-3 px-2 text-left text-body font-normal transition-none"
          ref={takeFocus ? focusRow : undefined}
          onClick={open}
        >
          <span ref={name} className="truncate">
            {row.name}
          </span>{" "}
          <span aria-hidden className="flex h-1 w-16">
            <span
              className="min-w-1 rounded-full bg-data/40"
              style={{ width: `${share * 100}%` }}
            />
          </span>
          <span className="text-right text-small text-text-secondary tabular-nums">
            {formatCount(row.uses)}
            <span className="sr-only"> {row.uses === 1 ? "use" : "uses"}</span>
          </span>
        </Button>
      </HomeTip>
    </li>
  );
}

const orList = (items: string[]) =>
  items.length > 1
    ? `${items.slice(0, -1).join(", ")} or ${items[items.length - 1]}`
    : items.join("");

interface HomeWeekProps {
  /** Null when no kept agent has readable history. */
  days: Days | null;
  /** The skills used most in `days`, most used first. */
  used: { name: string; uses: number }[];
  agentLabels: string[];
  reading: string[];
  /** The skill whose page was just closed, when this list opened it; its row takes focus back. */
  returnTo: string | null;
  openActivity: () => void;
  openSkill: (name: string) => void;
}

export function HomeWeek({
  days,
  used,
  agentLabels,
  reading,
  returnTo,
  openActivity,
  openSkill,
}: HomeWeekProps) {
  const progress = reading.length > 0 && (
    <p
      role="status"
      aria-label="Activity progress"
      className="mt-1 text-small text-pretty text-text-secondary"
    >
      Reading {joinNames(reading)} history…
    </p>
  );
  if (!days && progress) return <PageSection title="This week">{progress}</PageSection>;
  if (!days)
    return (
      <PageSection title="This week">
        <p className="pt-1.5 text-body">No recorded skill activity yet</p>
        <p className="mt-1 text-small text-pretty text-text-secondary">
          Uses show here once {orList(agentLabels) || "an agent"} runs a skill.
        </p>
      </PageSection>
    );
  const total = days.total.reduce((a, b) => a + b, 0);
  const most = used[0]?.uses ?? 1;
  return (
    <PageSection title="This week">
      {/* -mx-2 and px-2: the number sits on the title's left edge, the bars end on the right. The
          width is spelled out because a button does not stretch to its container, even as a
          block.
          -mt-1.5 takes back the top padding, so the bars start where the Agents rows do. */}
      <Button
        variant="ghost"
        className="-mx-2 -mt-1.5 h-auto w-[calc(100%+1rem)] items-start justify-between gap-4 px-2 py-1.5 font-normal"
        onClick={openActivity}
      >
        {/* As tall as the bars and set on their base, so the number and the bars share a line. */}
        <span className="flex h-8 items-end">
          <span className="flex items-baseline gap-2">
            <span className="text-display leading-none font-semibold tabular-nums">
              {formatCount(total)}
            </span>{" "}
            <span className="text-body leading-none text-text-secondary">
              {total === 1 ? "use" : "uses"}
            </span>
          </span>
        </span>
        <HomeTipScope place="mark">
          <WeekBars days={days} />
        </HomeTipScope>
        <span className="sr-only">
          {" "}
          this week. {days.names.map((name, i) => `${name} ${days.total[i]}`).join(", ")}. Open
          Activity
        </span>
      </Button>
      {used.length > 0 && (
        <section aria-label="Most used this week" className="mt-2">
          <HomeTipScope place="row">
            <ol className="-mx-2 grid grid-cols-[minmax(0,1fr)_auto_auto] gap-x-3">
              {used.map((row) => (
                <UsedRow
                  key={row.name}
                  row={row}
                  share={row.uses / most}
                  takeFocus={returnTo === row.name}
                  open={() => openSkill(row.name)}
                />
              ))}
            </ol>
          </HomeTipScope>
        </section>
      )}
      {progress}
    </PageSection>
  );
}
