import { useState } from "react";
import { ChevronRight, ChevronDown, List } from "lucide-react";
import { agentDisplayName, formatCount, usesIn30DaysBySkill } from "@skill-studio/lib";
import type { InstalledSkill, SkillCompare, SkillSnapshot } from "@skill-studio/lib";
import { Button, Popover, PopoverTrigger, PopoverContent } from "@skill-studio/ui";
import { useRowCursor, useRowCursorWindowEntry } from "../../hooks/useRowCursor";
import { inReview, useUsageReview } from "../../hooks/useUsageReview";
import type { ReviewGroup } from "../../hooks/useUsageReview";
import { parkEveryAgentPlan } from "../../lib/skill-lifecycle-target";
import { addToast } from "../../lib/toast";
import { runParkAction } from "../SkillDetail/skill-page-actions";
import { requestUsageComparison } from "../../hooks/useStoreReports";
import { adviceLabel } from "../../lib/skill-advice";
import type { SortMode } from "../../lib/skill-list-sort";

import { SkillSearch } from "./SkillSearch";
import { SkillListEmptyState } from "./SkillListEmptyState";
import { sortRows } from "./skill-row-format";

interface UsageReviewProps {
  group: ReviewGroup;
  resetKey: string;
  onGroup: (group: ReviewGroup) => void;
  onList: () => void;
  skills: InstalledSkill[];
  snapshot: SkillSnapshot;
  agents?: string[];
  active: boolean;
  initialKey: string | null;
  sort: SortMode;
  onOpen: (skill: InstalledSkill) => void;
  onClearFilters: () => void;
}

const PAGE_SIZE = 10;
const headings = {
  action: "to review",
  park: "worth parking",
  description: "with descriptions to check",
  settings: "with settings to check",
  keep: "to keep",
  wait: "with limited evidence",
  all: "in this review",
};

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
  group,
  resetKey,
  onGroup,
  onList,
  skills,
  snapshot,
  agents,
  active,
  initialKey,
  sort,
  onOpen,
  onClearFilters,
}: UsageReviewProps) {
  const {
    answers: byName,
    pending: loading,
    refreshing,
    warning,
  } = useUsageReview(snapshot, active, agents);
  // Filtering resets the page without remounting the grid and restoring focus to a row.
  const [position, setPosition] = useState({ resetKey, page: 0 });
  const setPage = (page: number) => setPosition({ resetKey, page });
  const page = position.page;
  if (position.resetKey !== resetKey) setPage(0);
  const [search, setSearch] = useState("");
  const [working, setWorking] = useState(false);
  const scoped = group !== "all";
  const matching = skills.filter((s) => inReview(group, byName.get(s.name)));
  const filtered = scoped
    ? matching.filter((s) => s.name.toLowerCase().includes(search.trim().toLowerCase()))
    : matching;
  const last = Math.max(0, Math.ceil(filtered.length / PAGE_SIZE) - 1);
  const start = Math.min(page, last) * PAGE_SIZE;
  const sorted = sortRows(filtered, sort, usesIn30DaysBySkill(snapshot.invocations, agents));
  // Stable sort keeps the selected sort within each recommendation.
  const rank = (skill: InstalledSkill) => {
    const advice = byName.get(skill.name)?.advice;
    return advice ? priority[advice] : Infinity;
  };
  sorted.sort((a, b) => rank(a) - rank(b));
  const groups = new Map<string, { total: number; members: InstalledSkill[] }>();
  for (const [index, skill] of sorted.entries()) {
    const compare = byName.get(skill.name);
    const label = loading
      ? "Checking all agents…"
      : compare
        ? adviceLabel(compare)
        : "Advice unavailable";
    const section = groups.get(label) ?? { total: 0, members: [] };
    section.total++;
    if (index >= start && index < start + PAGE_SIZE) section.members.push(skill);
    groups.set(label, section);
  }
  const visible = [...groups].filter(([, group]) => group.members.length);
  const rows = visible.flatMap(([, group]) => group.members);
  const open = (key: string) => {
    const skill = rows.find((s) => s.name === key);
    if (skill) onOpen(skill);
  };
  const { rowRef, containerRef, tabIndexFor, onGridKeyDown, followRow, focusCursor, statusText } =
    useRowCursor({ keys: rows.map((s) => s.name), onOpen: open, initialKey, active });
  useRowCursorWindowEntry(active, focusCursor);
  if (!scoped && !skills.length)
    return <SkillListEmptyState hasAnySkills onClearFilters={onClearFilters} />;
  const incomplete = Object.values(snapshot.history_status ?? {}).some(
    (v) => v && v !== "no_files",
  );
  const missing = skills.some((s) => !byName.has(s.name));
  const paused = warning || missing || (!skills.length && incomplete);
  const count = matching.length;
  const remaining =
    scoped && !count && !refreshing && !paused
      ? skills.filter((skill) => inReview("action", byName.get(skill.name))).length
      : 0;
  async function park(s: InstalledSkill) {
    if (refreshing || working || byName.get(s.name)?.advice !== "park") return;
    await runParkAction(s, addToast, setWorking);
  }
  const selected = agents?.length === 1 ? agentDisplayName(agents[0]) : "your selected agents";
  return (
    <div className="flex flex-col gap-3">
      {scoped && (
        <div className="flex flex-wrap items-center justify-between gap-2">
          <h2 className="text-heading font-semibold">
            {loading
              ? "Checking usage…"
              : count
                ? formatCount(count) + (count === 1 ? " skill " : " skills ") + headings[group]
                : paused
                  ? "Usage review paused"
                  : group === "action"
                    ? "No more suggestions"
                    : "No more skills in this group"}
          </h2>
          <Button size="sm" variant="ghost" onClick={onList}>
            <List />
            List all unused skills
          </Button>
        </div>
      )}
      <div className="flex flex-wrap items-center justify-between gap-2 text-small text-text-secondary">
        <p>No recorded use by {selected} in 30 days. Advice considers all agents.</p>
        <Button
          size="xs"
          variant="ghost"
          disabled={refreshing || working}
          onClick={requestUsageComparison}
        >
          {refreshing ? "Checking…" : paused ? "Try again" : "Refresh advice"}
        </Button>
      </div>
      {!loading && paused && (
        <p role="status" className="text-small text-warning">
          {warning ||
            (missing
              ? "Some skills are missing from the comparison."
              : "There isn’t enough history to suggest changes.")}
        </p>
      )}
      {scoped && (
        <details className="text-small text-text-secondary">
          <summary>How it works</summary>
          Skill Studio checks recorded uses, links and what each agent can see. Parking requires at
          least 30 days here, complete evidence, no recorded use and no links from another skill. A
          missing description can make a skill harder to find. Opening a review changes nothing.
        </details>
      )}
      {(scoped || last > 0) && (
        <div className="flex flex-wrap items-center gap-2 text-small text-text-secondary">
          {scoped && (
            <>
              <SkillSearch
                className="max-w-60"
                placeholder="Find a skill…"
                value={search}
                onChange={(query) => {
                  setSearch(query);
                  setPage(0);
                }}
              />
              <Button variant="ghost" size="sm" onClick={() => onGroup("all")}>
                All {formatCount(skills.length)} unused
              </Button>
            </>
          )}
          {filtered.length > 0 && (
            <span aria-live="polite" className="ml-auto tabular-nums">
              {formatCount(start + 1)}–{formatCount(start + rows.length)} of{" "}
              {formatCount(filtered.length)}
            </span>
          )}
          {last > 0 && (
            <>
              <Button
                size="sm"
                variant="outline"
                onClick={() => setPage(Math.min(page, last) - 1)}
                disabled={!start}
              >
                Previous
              </Button>
              <Button
                size="sm"
                variant="outline"
                onClick={() => setPage(page + 1)}
                disabled={page >= last}
              >
                Next
              </Button>
            </>
          )}
        </div>
      )}
      {remaining > 0 && (
        <Button size="sm" className="self-start" onClick={() => onGroup("action")}>
          Review {formatCount(remaining)} remaining {remaining === 1 ? "skill" : "skills"}
          <ChevronRight />
        </Button>
      )}
      {scoped && count > 0 && !rows.length && (
        <p className="text-small text-text-secondary">No skills match this search.</p>
      )}
      <div
        ref={containerRef}
        role="grid"
        aria-label="Skills"
        aria-busy={refreshing}
        className="flex flex-col gap-5"
        onKeyDown={(e) => {
          if (!(e.target instanceof Element && e.target.closest("button"))) onGridKeyDown(e);
        }}
        onFocus={followRow}
        onPointerDown={followRow}
      >
        {visible.map(([label, { total, members }]) => (
          <div key={label} role="rowgroup" aria-label={label}>
            <div role="row" className="flex h-7 items-center rounded-sm bg-bg-secondary px-3">
              <div role="columnheader" className="text-small font-medium text-text-secondary">
                {label}
                <span className="ml-2 font-normal text-text-tertiary tabular-nums">
                  {formatCount(total)}
                </span>
              </div>
            </div>
            {members.map((skill) => {
              const compare = byName.get(skill.name);
              const activity = compare && usedBy(compare);
              return (
                <div
                  key={skill.name}
                  role="row"
                  ref={rowRef(skill.name)}
                  tabIndex={tabIndexFor(skill.name)}
                  onClick={(e) => {
                    if (
                      e.target instanceof Element &&
                      e.currentTarget.contains(e.target) &&
                      !e.target.closest("button")
                    )
                      onOpen(skill);
                  }}
                  className="grid min-h-14 [content-visibility:auto] [contain-intrinsic-block-size:auto_40px] cursor-pointer grid-cols-[minmax(0,2fr)_minmax(0,3fr)_auto] items-center gap-4 rounded-sm border-b border-border-subtle px-3 py-2 text-body last:border-b-0 hover:bg-bg-secondary focus-visible:outline-2 focus-visible:outline-accent -outline-offset-2"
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
                  <div role="gridcell">
                    {compare &&
                    active &&
                    ((compare.advice === "park" && parkEveryAgentPlan(skill).targets.length > 0) ||
                      (compare.advice === "make_visible" &&
                        compare.advice_agent &&
                        compare.agents[compare.advice_agent]?.listed_as === "name_only")) ? (
                      <ReviewAction
                        skill={skill}
                        compare={compare}
                        busy={working || (refreshing && compare.advice === "park")}
                        onPark={() => park(skill)}
                        onOpen={() => onOpen(skill)}
                      />
                    ) : (
                      <Button
                        size="icon-xs"
                        variant="ghost"
                        aria-label={"Open " + skill.name}
                        onClick={() => onOpen(skill)}
                      >
                        <ChevronRight />
                      </Button>
                    )}
                  </div>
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

interface ReviewActionProps {
  skill: InstalledSkill;
  compare: SkillCompare;
  busy: boolean;
  onPark: () => Promise<void>;
  onOpen: () => void;
}
function ReviewAction({ skill, compare, busy, onPark, onOpen }: ReviewActionProps) {
  const [open, setOpen] = useState(false);
  const parking = compare.advice === "park";
  return (
    <Popover open={open} onOpenChange={setOpen}>
      <PopoverTrigger render={<Button size="sm" variant="outline" disabled={busy} />}>
        {parking ? "Park…" : "Compare"}
        {!parking && <ChevronDown />}
      </PopoverTrigger>
      <PopoverContent
        align="end"
        className="w-96 space-y-3 text-body break-words"
        aria-label={parking ? "Confirm park" : "Compare descriptions"}
      >
        {parking ? (
          <>
            <p className="font-semibold">Park {skill.name} for every agent?</p>
            <p>Parking moves the skill out of your agents’ folders. Restore it from Parked.</p>
            <div className="flex justify-end gap-2">
              <Button variant="ghost" size="sm" onClick={() => setOpen(false)}>
                Cancel
              </Button>
              <Button
                size="sm"
                disabled={busy}
                onClick={() => {
                  setOpen(false);
                  void onPark();
                }}
              >
                Park skill
              </Button>
            </div>
          </>
        ) : (
          <>
            <p className="font-semibold">Saved skill</p>
            <p>{skill.name}</p>
            <p className="max-h-40 overflow-y-auto text-text-secondary">{skill.description}</p>
            <p className="border-t border-border-subtle pt-3 font-semibold">
              {agentDisplayName(compare.advice_agent ?? "")} preview
            </p>
            <p>{skill.name}</p>
            <Button size="sm" variant="outline" onClick={onOpen}>
              Open skill
              <ChevronRight />
            </Button>
          </>
        )}
      </PopoverContent>
    </Popover>
  );
}
