import { ChevronRight } from "lucide-react";
import { agentDisplayName, formatCount, usesIn30DaysBySkill } from "@skill-studio/lib";
import type { InstalledSkill, SkillCompare, SkillSnapshot } from "@skill-studio/lib";
import { Button } from "@skill-studio/ui";
import { useRowCursor, useRowCursorWindowEntry } from "../../hooks/useRowCursor";
import { requestUsageComparison, useUsageCompare } from "../../hooks/useStoreReports";
import { adviceLabel } from "../../lib/skill-advice";
import type { SortMode } from "../../lib/skill-list-sort";

import { SkillListEmptyState } from "./SkillListEmptyState";
import { sortRows } from "./skill-row-format";

interface UsageReviewProps {
  skills: InstalledSkill[];
  snapshot: SkillSnapshot;
  agents?: string[];
  active: boolean;
  initialKey: string | null;
  sort: SortMode;
  onOpen: (skill: InstalledSkill) => void;
  onClearFilters: () => void;
}

// Recheck on new usage, changes to readers or edits to linked skills. Typing
// in the filter and background update checks don't change this evidence.
function evidenceKey(snapshot: SkillSnapshot) {
  return JSON.stringify([
    snapshot.history_status,
    snapshot.scan_partial,
    snapshot.skills.map((s) => [
      s.name,
      s.parked,
      s.deployments.map((d) => [d.path, d.content_hash]),
    ]),
    snapshot.invocations.map((stat) => [stat.skill, stat.by_harness_30_days]),
  ]);
}

const priority = {
  park: 0,
  make_visible: 1,
  turn_off: 2,
  manual_only: 3,
  keep: 4,
  not_enough_evidence: 5,
} satisfies Record<SkillCompare["advice"], number>;

function usedBy(compare: SkillCompare) {
  const activity = [];
  for (const [id, { uses }] of Object.entries(compare.agents)) {
    if (uses > 0) {
      activity.push(
        `${agentDisplayName(id)} · ${formatCount(uses)} ${uses === 1 ? "use" : "uses"}`,
      );
    }
  }
  return activity.join(" · ");
}

/** Home's filter picks the rows. Only the all-agent comparison supplies the advice. */
export function UsageReview({
  skills,
  snapshot,
  agents,
  active,
  initialKey,
  sort,
  onOpen,
  onClearFilters,
}: UsageReviewProps) {
  const report = useUsageCompare(evidenceKey(snapshot));

  const data = report?.data;
  const loading = !report || report.refreshing;

  const byName = new Map(data?.rows.map((row) => [row.skill, row.compare]));
  const sorted = sortRows(skills, sort, usesIn30DaysBySkill(snapshot.invocations, agents));
  // Stable sort keeps the selected sort within each recommendation.
  const rank = (skill: InstalledSkill) => {
    const advice = byName.get(skill.name)?.advice;
    return advice ? priority[advice] : Infinity;
  };
  sorted.sort((a, b) => rank(a) - rank(b));
  const groups = new Map<string, InstalledSkill[]>();
  for (const skill of sorted) {
    const compare = byName.get(skill.name);
    const label =
      loading && !data
        ? "Checking all agents…"
        : compare
          ? adviceLabel(compare)
          : "Advice unavailable";
    const group = groups.get(label) ?? [];
    group.push(skill);
    groups.set(label, group);
  }
  const rows = [...groups.values()].flat();
  const open = (key: string) => {
    const skill = rows.find((s) => s.name === key);
    if (skill) onOpen(skill);
  };
  const { rowRef, containerRef, tabIndexFor, onGridKeyDown, followRow, focusCursor, statusText } =
    useRowCursor({ keys: rows.map((s) => s.name), onOpen: open, initialKey, active });
  useRowCursorWindowEntry(active, focusCursor);
  if (!rows.length) return <SkillListEmptyState hasAnySkills onClearFilters={onClearFilters} />;
  const selected = agents?.length === 1 ? agentDisplayName(agents[0]) : "your selected agents";
  return (
    <div className="flex flex-col gap-3">
      <div className="flex items-center justify-between gap-3 text-small text-text-secondary">
        <p>No recorded use by {selected} in 30 days. Advice considers all agents.</p>
        <Button size="xs" variant="ghost" disabled={loading} onClick={requestUsageComparison}>
          {loading ? "Checking…" : report?.error ? "Try again" : "Refresh advice"}
        </Button>
      </div>
      {report?.error && (
        <p role="alert" className="text-small text-warning">
          Couldn’t compare usage. {report.error}
        </p>
      )}
      {data?.partial && (
        <p role="status" className="text-small text-warning">
          {data.notes?.join(" ") || "Some history or skill folders could not be read."}
        </p>
      )}
      <div
        ref={containerRef}
        role="grid"
        aria-label="Skills"
        aria-busy={loading}
        className="flex flex-col gap-5"
        onKeyDown={onGridKeyDown}
        onFocus={followRow}
        onPointerDown={followRow}
      >
        {[...groups].map(([label, group]) => (
          <div key={label} role="rowgroup" aria-label={label}>
            <div role="row" className="flex h-7 items-center rounded-sm bg-bg-secondary px-3">
              <div role="columnheader" className="text-small font-medium text-text-secondary">
                {label}
                <span className="ml-2 font-normal text-text-tertiary tabular-nums">
                  {formatCount(group.length)}
                </span>
              </div>
            </div>
            {group.map((skill) => {
              const compare = byName.get(skill.name);
              const activity = compare && usedBy(compare);
              return (
                <div
                  key={skill.name}
                  role="row"
                  ref={rowRef(skill.name)}
                  tabIndex={tabIndexFor(skill.name)}
                  onClick={() => onOpen(skill)}
                  className="grid min-h-14 [content-visibility:auto] [contain-intrinsic-block-size:auto_40px] cursor-pointer grid-cols-[minmax(0,2fr)_minmax(0,3fr)_16px] items-center gap-4 rounded-sm border-b border-border-subtle px-3 py-2 text-body last:border-b-0 hover:bg-bg-secondary focus-visible:outline-2 focus-visible:outline-accent -outline-offset-2"
                >
                  <div
                    role="gridcell"
                    className="min-w-0"
                    aria-label={skill.name}
                    aria-description={skill.description ?? undefined}
                  >
                    <p className="truncate font-medium">{skill.name}</p>
                    <p className="truncate text-small text-text-secondary">
                      {skill.description || skill.source}
                    </p>
                  </div>
                  <div role="gridcell" className="text-small break-words text-text-secondary">
                    {activity && <p className="font-medium text-text-primary">{activity}</p>}
                    {compare?.why ?? (loading ? "" : "Open the skill to inspect its history.")}
                  </div>
                  <ChevronRight size={14} className="text-text-tertiary" aria-hidden />
                </div>
              );
            })}
          </div>
        ))}
      </div>
      <div role="status" className="sr-only">
        {statusText}
      </div>
    </div>
  );
}
