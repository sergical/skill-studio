// ============================================================================
// HomeNeeds - Home's lead card: does anything need the user now? Each count
// opens Skills filtered to exactly those skills, every broken skill has its
// own row and button, Update all updates the skills in the updates count, and
// the usage review says which unused skills have a suggestion. What needs
// nothing is one quiet link in the footer.
// ============================================================================

import { useRef } from "react";
import {
  ChevronRight,
  CircleAlert,
  CircleArrowDown,
  LoaderCircle,
  RefreshCw,
  TriangleAlert,
} from "lucide-react";
import {
  ATTENTION_ANY_LABEL,
  ATTENTION_ROW_LABEL,
  formatCount,
  skillsPageRows,
} from "@skill-studio/lib";
import type { AttentionCategory, InstalledSkill, SkillSnapshot } from "@skill-studio/lib";
import { Button, cn, Popover, PopoverContent, PopoverTrigger } from "@skill-studio/ui";
import { useActiveUpdateAll } from "../../hooks/skillBatchUpdates";
import { inReview, useUsageReview } from "../../hooks/useUsageReview";
import type { ReviewGroup } from "../../hooks/useUsageReview";
import { failureAdvice } from "../../lib/failure-advice";
import { RowFixButton } from "../SkillList/RowFixButton";
import { rowState } from "../SkillList/skill-row-state";
import { UpdateAllButton } from "../SkillList/UpdateAllButton";
import { useSkillListAct } from "../SkillList/useSkillListAct";
import { cutHeadline, homeAsks, homeNeeds, plural } from "./home-asks";
import type { HomeCount, HomeCounts, HomeNeed } from "./home-asks";
import type { HomeAgent } from "./home-agents";
import { HomePrompt } from "./HomePrompt";
import { HomeTip, HomeTipScope } from "./HomeTip";
import { HomeUsage } from "./HomeUsage";
import { isClipped } from "./is-clipped";
import type { UpdateCheck } from "./useUpdateCheck";

/** Rows in the card: this many, or fewer beside a usage review. Broken skills go past it, up to
 * `BROKEN_ROWS`, because Home names what an agent does not load. */
const ROWS = 6;
const ROWS_WITH_REVIEW = 3;
const BROKEN_ROWS = 12;

const COUNT_TONE = { error: "text-error", warning: "text-warning", neutral: "text-text-primary" };

// The Skills table's marks for the same three states, so a state looks the same on both pages.
const STATE_MARK = {
  broken: { Icon: CircleAlert, tone: "text-error" },
  warning: { Icon: TriangleAlert, tone: "text-warning" },
  update: { Icon: CircleArrowDown, tone: "text-text-tertiary" },
} satisfies Record<AttentionCategory, { Icon: typeof CircleAlert; tone: string }>;

/** The ref of the row to return to after its skill's page closes. */
const focusRow = (row: HTMLElement | null) => row?.focus();

interface NeedRowProps {
  need: HomeNeed;
  skill: InstalledSkill | undefined;
  takeFocus: boolean;
  open: () => void;
  act: (label: string, skill: InstalledSkill) => void;
}

function NeedRow({ need, skill, takeFocus, open, act }: NeedRowProps) {
  const name = useRef<HTMLSpanElement>(null);
  const why = useRef<HTMLSpanElement>(null);
  const { Icon, tone } = STATE_MARK[need.category];
  return (
    <li className="group/row col-span-full grid grid-cols-subgrid items-center">
      <HomeTip
        lines={() => [
          ...(isClipped(name.current) ? [{ text: need.name, oneLine: true }] : []),
          ...(isClipped(why.current) ? [{ text: need.why.text }] : []),
          ...need.why.more,
        ]}
      >
        <Button
          variant="ghost"
          className="col-span-3 grid h-8 grid-cols-subgrid items-center justify-start gap-3 px-2 text-left text-body font-normal transition-none"
          ref={takeFocus ? focusRow : undefined}
          onClick={open}
        >
          <Icon aria-hidden className={cn("size-3.5", tone)} />
          <span ref={name} className="truncate">
            {need.name}
          </span>{" "}
          <span ref={why} className="truncate text-small text-text-secondary">
            {need.why.text}
          </span>
          <span className="sr-only">, {ATTENTION_ROW_LABEL[need.category]}</span>
        </Button>
      </HomeTip>
      {/* The same fix as the skill's row on Skills; a problem that only its page can fix opens it. */}
      {skill && (
        <RowFixButton skill={skill} label={rowState(skill)?.action ?? "Open"} onAct={act} />
      )}
    </li>
  );
}

interface MissedCheckProps {
  updateCheck: UpdateCheck & { missed: string };
}

/** Right under the counts: the updates count comes from a check that did not reach every skill. */
function MissedCheck({ updateCheck }: MissedCheckProps) {
  const { missed, pending, ranHere, check } = updateCheck;
  return (
    <div
      role="status"
      className="flex min-h-9 items-center justify-between gap-3 border-t border-border-subtle px-4 py-1.5 text-small text-text-secondary"
    >
      {pending ? (
        <span className="flex items-center gap-2">
          <LoaderCircle aria-hidden className="size-3.5 motion-safe:animate-spin" />
          Checking for updates…
        </span>
      ) : (
        <>
          <TriangleAlert aria-hidden className="size-3.5 shrink-0 text-warning" />
          <p className="min-w-0 flex-1 text-pretty">
            {ranHere ? "Checked again. Some" : "Some"} skills were not checked, so there may be more
            updates. {failureAdvice(missed)}
          </p>
          <span className="-mr-2 flex shrink-0 items-center">
            <Popover>
              <PopoverTrigger render={<Button variant="ghost" size="xs" />}>Details</PopoverTrigger>
              <PopoverContent
                side="bottom"
                align="end"
                aria-label="Why some skills were not checked"
                className="w-80 bg-bg-elevated text-small text-text-primary ring-border"
              >
                <div
                  role="region"
                  aria-label="Error details"
                  tabIndex={0}
                  className="max-h-40 select-text overflow-y-auto whitespace-pre-line break-words text-text-secondary focus-visible:outline-2 focus-visible:outline-accent"
                >
                  {missed}
                </div>
              </PopoverContent>
            </Popover>
            <Button variant="ghost" size="xs" onClick={check}>
              Try again
            </Button>
          </span>
        </>
      )}
    </div>
  );
}

interface HomeNeedsProps {
  snapshot: SkillSnapshot;
  counts: HomeCounts;
  agents: HomeAgent[];
  /** Whether Home is on screen, so the usage comparison runs only then. */
  active: boolean;
  /** Why no unused skill can be suggested, when the history cannot say. */
  historyGap: string | null;
  updateCheck: UpdateCheck;
  /** The skill whose page was just closed; its row takes focus back. */
  returnTo: string | null;
  openCount: (count: HomeCount) => void;
  openReview: (group: ReviewGroup) => void;
  openSkill: (name: string) => void;
  openNeeds: () => void;
  /** Opens the page that connects the MCP server; set while no agent has it. */
  connectServer?: () => void;
}

export function HomeNeeds({
  snapshot,
  counts,
  agents,
  active,
  historyGap,
  updateCheck,
  returnTo,
  openCount,
  openReview,
  openSkill,
  openNeeds,
  connectServer,
}: HomeNeedsProps) {
  const agentIds = agents.map((agent) => agent.id);
  const review = useUsageReview(snapshot, active, agentIds);
  const { handleAct, dialog } = useSkillListAct(openSkill, undefined);
  const batch = useActiveUpdateAll();

  const suggested = counts.unused.filter((name) => inReview("action", review.answers.get(name)));
  const idle = counts.unused.length - suggested.length;
  const reviewing = counts.unused.length > 0;
  const { tasks, chips } = homeAsks(counts, agents, suggested);
  const needs = homeNeeds(counts);
  const room = suggested.length > 0 ? ROWS_WITH_REVIEW : ROWS;
  const broken = needs.filter((need) => need.category === "broken").length;
  const named = needs.slice(0, Math.max(room, Math.min(broken, BROKEN_ROWS)));
  const more = needs.length - named.length;
  const byName = new Map(skillsPageRows(snapshot.skills).map((skill) => [skill.name, skill]));
  const updates = counts.updates.flatMap((name) => byName.get(name) ?? []);

  const cut = cutHeadline(agents);
  // Only the usage review has something to say, so it leads the card.
  const alone = chips.length === 0 && !cut && suggested.length > 0;
  const { missed, pending: checking, caption } = updateCheck;
  const prompt = tasks.length > 0 && (
    <HomePrompt tasks={tasks} connect={connectServer} compact={alone} />
  );
  const check = missed === null && (
    <span className="-mr-2 ml-auto flex items-center gap-1 text-caption text-text-tertiary">
      {caption}
      <Button
        variant="ghost"
        size="xs"
        className="text-text-secondary"
        disabled={checking}
        onClick={updateCheck.check}
      >
        <RefreshCw aria-hidden className={checking ? "motion-safe:animate-spin" : undefined} />
        {checking ? "Checking for updates…" : "Check for updates"}
      </Button>
    </span>
  );
  const quiet =
    !review.pending && idle > 0 ? (
      <Button
        variant="ghost"
        size="xs"
        className="-ml-2 text-text-secondary"
        onClick={() => openReview("rest")}
      >
        {plural(idle, "unused skill")} {idle === 1 ? "needs" : "need"} no action
        <ChevronRight aria-hidden className="opacity-60" />
      </Button>
    ) : (
      historyGap && (
        <p className="min-w-0 flex-1 basis-48 py-1 text-small text-pretty text-text-secondary">
          {historyGap}
        </p>
      )
    );
  // A card that says only "Nothing needs you" is one line, and the check ends it.
  const oneLine = tasks.length === 0 && !quiet && !reviewing;

  return (
    <section
      aria-label={ATTENTION_ANY_LABEL}
      className="rounded-lg border border-border-subtle bg-bg-secondary"
    >
      {!alone && (
        <div className="flex flex-wrap items-center justify-between gap-x-6 gap-y-3 px-4 py-3">
          {chips.length > 0 ? (
            // -mx-2 and each count's px-2 put the first number on the card's text edge.
            <div className="-mx-2 flex flex-wrap items-baseline gap-x-2">
              {chips.map((count) => (
                <Button
                  key={count.id}
                  variant="ghost"
                  className="h-auto items-baseline gap-1.5 px-2 py-0.5 font-normal"
                  onClick={() => openCount(count)}
                >
                  <span
                    className={cn(
                      "text-display leading-8 font-semibold tabular-nums",
                      COUNT_TONE[count.tone],
                    )}
                  >
                    {formatCount(count.count)}
                  </span>{" "}
                  <span className="text-body text-text-secondary">{count.word}</span>
                </Button>
              ))}
            </div>
          ) : (
            <div>
              <p className="text-heading leading-8 font-semibold">
                {cut ?? (missed ? "Nothing broken, no warnings" : "Nothing needs you")}
              </p>
              {cut && (
                <p className="text-small text-text-secondary">Nothing broken, no warnings.</p>
              )}
            </div>
          )}
          <div className="flex items-center gap-2">
            {(updates.length > 0 || batch) && <UpdateAllButton size="sm" updates={updates} />}
            {prompt}
            {oneLine && check}
          </div>
        </div>
      )}
      {batch ? (
        <p className="flex min-h-9 items-center gap-2 border-t border-border-subtle px-4 py-1.5 text-small text-text-secondary">
          <LoaderCircle aria-hidden className="size-3.5 motion-safe:animate-spin" />
          <span className="tabular-nums">
            {batch.isStopping ? "Stopping after this skill" : "Updating skills"}
            {batch.progress.total > 0 &&
              ` · ${formatCount(batch.progress.done)} of ${formatCount(batch.progress.total)}`}
          </span>
        </p>
      ) : (
        missed !== null && <MissedCheck updateCheck={{ ...updateCheck, missed }} />
      )}
      {named.length > 0 && (
        // One grid for every row: marks, names, reasons and buttons each start on one shared edge.
        // The list's p-2 and a row's px-2 put the marks on the card's text edge.
        <HomeTipScope place="row">
          <ul className="grid grid-cols-[auto_fit-content(45%)_minmax(0,1fr)_auto] gap-x-3 border-t border-border-subtle p-2">
            {named.map((need) => (
              <NeedRow
                key={need.name}
                need={need}
                skill={byName.get(need.name)}
                takeFocus={returnTo === need.name}
                open={() => openSkill(need.name)}
                act={(label, skill) => void handleAct(label, skill)}
              />
            ))}
          </ul>
          {more > 0 && (
            <Button
              variant="ghost"
              size="xs"
              className="-mt-1 mb-2 ml-2 text-text-secondary"
              onClick={openNeeds}
            >
              {formatCount(more)} more in Skills
              <ChevronRight aria-hidden className="opacity-60" />
            </Button>
          )}
        </HomeTipScope>
      )}
      {reviewing && (
        <HomeUsage
          names={suggested}
          onlyPark={suggested.every((name) => review.answers.get(name)?.advice === "park")}
          agents={agentIds}
          pending={review.pending}
          refreshing={review.refreshing}
          paused={Boolean(review.warning)}
          alone={alone}
          open={() => openReview("action")}
          options={alone && prompt}
        />
      )}
      {!oneLine && (quiet || check) && (
        <div className="flex min-h-9 flex-wrap items-center justify-between gap-x-4 border-t border-border-subtle px-4 py-1">
          {quiet}
          {check}
        </div>
      )}
      {dialog}
    </section>
  );
}
