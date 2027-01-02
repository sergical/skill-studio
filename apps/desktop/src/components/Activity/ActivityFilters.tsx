// ============================================================================
// ActivityFilters - The Activity page's harness and trigger filter menus, and
// the `useActivityLens` hook that owns their state plus the data every
// section derives from it. Only harnesses with a usage reader in core, kept
// as the user's agents, AND turned on in Settings' discovery switches are
// offered; if the selected harness gets turned off underneath the filter, it
// resets to "all".
// ============================================================================

import { ChevronDown, Layers } from "lucide-react";
import {
  ALL_ACTIVITY,
  HARNESS_CATALOG,
  dayTotals,
  agentDisplayName,
  formatCount,
  heatmapDateRangeLocal,
  TRIGGERS,
  triggerLabel,
  historyByHarness,
  historyByTrigger,
  historyNote,
} from "@skill-studio/lib";
import type {
  ActivityFilter,
  AgentId,
  HarnessFilter,
  SkillInvocationStats,
  SkillHistory,
  TriggerFilter,
} from "@skill-studio/lib";
import { Button } from "@skill-studio/ui";
import { useClientIds } from "../../hooks/useClientRows";
import { HarnessIcon } from "../ui/HarnessIcon";
import { MenuControl, MenuRadioGroup, MenuRadioItem, MenuSeparator } from "../ui/MenuControl";
import { useLoad } from "../../hooks/useLoad";
import { useAppStore } from "../../store/appStore";

/** Harnesses with a usage reader in `crates/skill-studio-core/src/skill_uses/`, in menu order. */
const USAGE_READER_HARNESSES: AgentId[] = HARNESS_CATALOG.flatMap((row) =>
  row.usageReader ? [row.id] : [],
);

const FILTER_TRIGGER =
  "inline-flex h-(--control-height) cursor-pointer items-center gap-1.5 rounded-sm border border-border bg-transparent px-2.5 text-body text-text-secondary transition-colors hover:bg-bg-hover hover:text-text-primary data-popup-open:bg-bg-hover";
const ITEM = "pr-8";

/** Filter state, the harnesses turned on in Settings, and the data every section derives from them. */
export function useActivityLens(stats: SkillInvocationStats[], now: Date, history?: SkillHistory) {
  const stored = useAppStore((state) => state.activityFilter);
  const setFilter = useAppStore((state) => state.setActivityFilter);
  const getDiscoverySources = useAppStore((state) => state.getDiscoverySources);
  const sources = useLoad("discovery-sources", getDiscoverySources);
  // Settings couldn't be read: show every harness with a usage reader rather than none.
  let enabledHarnesses: Set<string> | null = null;
  if (sources.data) {
    enabledHarnesses = new Set();
    for (const source of sources.data) if (source.enabled) enabledHarnesses.add(source.harness);
  } else if (sources.error !== null) {
    enabledHarnesses = new Set(USAGE_READER_HARNESSES);
  }
  const kept = useClientIds();
  const offered = (id: string) =>
    Boolean(enabledHarnesses?.has(id)) && (!kept || kept.includes(id));
  // A harness turned off in Settings or no longer kept can't stay selected: the page shows every
  // harness instead.
  const harness =
    stored.harness !== "all" && enabledHarnesses !== null && !offered(stored.harness)
      ? "all"
      : stored.harness;
  const { trigger } = stored;
  const filter: ActivityFilter = { harness, trigger };
  const setHarness = (next: HarnessFilter) => setFilter({ harness: next, trigger });
  const setTrigger = (next: TriggerFilter) => setFilter({ harness, trigger: next });
  const clearFilter = () => setFilter(ALL_ACTIVITY);

  const dates = heatmapDateRangeLocal(now).dates;
  const days = dayTotals(stats, filter);
  const historyTotal = Object.values(days).reduce((a, b) => a + b, 0);
  const agents = USAGE_READER_HARNESSES.filter(offered);

  return {
    harness,
    setHarness,
    trigger,
    setTrigger,
    clearFilter,
    filter,
    dates,
    days,
    historyTotal,
    enabledHarnesses,
    agents,
    notes: new Map(agents.map((id) => [id, historyNote(history ?? { invocations: stats }, id)])),
  };
}

export type ActivityLens = ReturnType<typeof useActivityLens>;

export function ActivityFilters({
  stats,
  harness,
  setHarness,
  trigger,
  setTrigger,
  clearFilter,
  agents: harnesses,
  notes,
}: Pick<
  ActivityLens,
  "harness" | "setHarness" | "trigger" | "setTrigger" | "clearFilter" | "agents" | "notes"
> & {
  stats: SkillInvocationStats[];
}) {
  const harnessCounts = historyByHarness(stats, trigger);
  const triggerCounts = historyByTrigger(stats, harness);
  const harnessTotal = Object.values(harnessCounts).reduce((a: number, b) => a + (b ?? 0), 0);
  const triggerTotal = Object.values(triggerCounts).reduce((a: number, b) => a + (b ?? 0), 0);
  const showClear = harness !== "all" || trigger !== "all";

  return (
    <>
      <MenuControl
        triggerClassName={FILTER_TRIGGER}
        triggerAriaLabel="Filter by agent"
        popupClassName="min-w-60"
        trigger={
          <>
            {harness === "all" ? (
              <Layers size={14} className="text-icon-muted" aria-hidden="true" />
            ) : (
              // SAFETY: HarnessFilter is AgentId | "all"; the "all" branch is handled above.
              <HarnessIcon harness={harness as AgentId} size={14} />
            )}
            {harness === "all" ? "All agents" : agentDisplayName(harness)}
            <ChevronDown size={12} className="text-icon-muted" aria-hidden="true" />
          </>
        }
      >
        <MenuRadioGroup
          value={harness}
          // SAFETY: MenuRadioItem values below are only "all" or a HarnessFilter member.
          onValueChange={(v) => setHarness(v as HarnessFilter)}
        >
          <MenuRadioItem value="all" closeOnClick className={ITEM}>
            <Layers size={14} className="text-icon-muted" aria-hidden="true" />
            All agents
            <span className="ml-auto pl-4 text-small text-text-tertiary tabular-nums">
              {formatCount(harnessTotal)}
            </span>
          </MenuRadioItem>
          <MenuSeparator />
          {harnesses.map((id) => {
            const n = harnessCounts[id] ?? 0;
            return (
              <MenuRadioItem key={id} value={id} disabled={n === 0} closeOnClick className={ITEM}>
                <HarnessIcon harness={id} size={14} muted={n === 0} />
                {agentDisplayName(id)}
                <span className="ml-auto pl-4 text-small text-text-tertiary tabular-nums">
                  {n > 0 ? formatCount(n) : (notes.get(id) ?? "No uses")}
                </span>
              </MenuRadioItem>
            );
          })}
        </MenuRadioGroup>
      </MenuControl>
      <MenuControl
        triggerClassName={FILTER_TRIGGER}
        triggerAriaLabel="Filter by trigger"
        popupClassName="min-w-64"
        trigger={
          <>
            {trigger === "all" ? "Any trigger" : triggerLabel(trigger)}
            <ChevronDown size={12} className="text-icon-muted" aria-hidden="true" />
          </>
        }
      >
        <MenuRadioGroup
          value={trigger}
          // SAFETY: MenuRadioItem values below are only "all" or a TriggerFilter member.
          onValueChange={(v) => setTrigger(v as TriggerFilter)}
        >
          <MenuRadioItem value="all" closeOnClick className={ITEM}>
            Any trigger
            <span className="ml-auto pl-4 text-small text-text-tertiary tabular-nums">
              {formatCount(triggerTotal)}
            </span>
          </MenuRadioItem>
          <MenuSeparator />
          {TRIGGERS.map(({ id, label, hint }) => {
            const n = triggerCounts[id] ?? 0;
            if (n === 0 && id !== trigger) return null;
            return (
              <MenuRadioItem
                key={id}
                value={id}
                disabled={n === 0}
                closeOnClick
                className={`${ITEM} h-auto py-1.5`}
              >
                <span className="flex flex-col">
                  <span>{label}</span>
                  <span className="text-small text-text-tertiary">{hint}</span>
                </span>
                <span className="ml-auto self-start pl-4 text-small text-text-tertiary tabular-nums">
                  {n === 0 ? "No uses" : formatCount(n)}
                </span>
              </MenuRadioItem>
            );
          })}
        </MenuRadioGroup>
      </MenuControl>
      {showClear && (
        <Button variant="ghost" size="sm" className="text-text-tertiary" onClick={clearFilter}>
          Clear
        </Button>
      )}
    </>
  );
}
