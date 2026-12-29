// ============================================================================
// HomeView - Whether your skills need you, and which ones. The lead card
// counts what is broken, has warnings, has updates or sits unused, names the
// skills, and hands all of it to an agent as one prompt. Two quieter sections
// say what the agents used this week and what each one sees.
// ============================================================================

import { useState } from "react";
import { Plus } from "lucide-react";
import {
  agentDisplayName,
  agentsWithHistory,
  HARNESS_CATALOG,
  historyNote,
  joinNames,
} from "@skill-studio/lib";
import type { BackgroundTaskStatus, SkillSnapshot } from "@skill-studio/lib";
import { Button } from "@skill-studio/ui";
import { useClientIds } from "../../hooks/useClientRows";
import { useMcpConnections } from "../../hooks/useMcpConnections";
import { useAppStore } from "../../store/appStore";
import { ScanPartialBanner } from "../SkillList/ScanPartialBanner";
import { FirstScanState, type FirstScanStateProps } from "../SkillList/FirstScanState";
import { PageShell } from "../Shell/PageShell";
import { dailyUses, homeAgent, mostUsed } from "./home-agents";
import { cutHeadline, homeAsks, homeCounts, homeNeeds, NEEDS_FILTER } from "./home-asks";
import { HomeAgents } from "./HomeAgents";
import { HomeNeeds } from "./HomeNeeds";
import { HomeWeek } from "./HomeWeek";
import { useHomeListing } from "./useHomeListing";
import { useUpdateCheck } from "./useUpdateCheck";

const NO_UPDATE_CHECK: SkillSnapshot["update_check"] = {
  checked_at: null,
  gh_status: "ok",
  message: null,
  updates_available: 0,
  upstream_ahead: [],
};

interface HomeViewProps extends FirstScanStateProps {
  snapshot: SkillSnapshot | undefined;
  updateTask?: BackgroundTaskStatus;
  /** Whether Home is the view on screen right now - `false` while it's kept mounted but hidden
   * behind an open skill's page, so it reads agents' skill lists only while shown. */
  active: boolean;
}

// One grid for every width. Narrow: the card, the week, the agents, in one column. From 44rem the
// week and the agents share a row under the card. 60rem is as wide as Home gets: past it a row's
// name and its number drift too far apart to read as one line.
const PAGE = "@container max-w-240";
const GRID = "grid grid-cols-1 gap-x-12 gap-y-8 @[44rem]:grid-cols-2";
const LEAD = "min-w-0 @[44rem]:col-span-2";

/** First-scan loading state in the loaded layout's shape, so Home fades in without a jump and
 * "No skills yet" only ever means the scan found nothing. */
function HomeSkeleton() {
  const bar = "animate-pulse rounded-xs bg-bg-tertiary motion-reduce:animate-none";
  const section = (
    <div className="flex flex-col gap-3">
      <div className={`h-5 w-24 ${bar}`} />
      <div className={`h-8 w-40 ${bar}`} />
      <div className={`h-4 w-full ${bar}`} />
      <div className={`h-4 w-2/3 ${bar}`} />
    </div>
  );
  return (
    <PageShell title="Home">
      <div className={PAGE}>
        <p
          role="status"
          aria-label="Scanning installed skills"
          className="mb-3 text-body text-text-secondary"
        >
          Scanning installed skills…
        </p>
        <div className={GRID} aria-hidden="true">
          <div className={LEAD}>
            <div className="flex flex-col gap-4 rounded-lg border border-border-subtle bg-bg-secondary p-4">
              <div className={`h-8 w-64 ${bar}`} />
              <div className={`h-4 w-full ${bar}`} />
              <div className={`h-4 w-full ${bar}`} />
              <div className={`h-4 w-2/3 ${bar}`} />
            </div>
          </div>
          {section}
          {section}
        </div>
      </div>
    </PageShell>
  );
}

export function HomeView({
  snapshot,
  isLoading,
  error,
  onRetry,
  updateTask,
  active,
}: HomeViewProps) {
  const updateCheck = useUpdateCheck(snapshot?.update_check ?? NO_UPDATE_CHECK, updateTask);
  const navigate = useAppStore((s) => s.setActiveView);
  const replaceFilter = useAppStore((s) => s.replaceSkillListFilter);
  const openAddSkillSheet = useAppStore((s) => s.openAddSkillSheet);
  const openSkill = useAppStore((s) => s.openSkill);
  const lastClosedSkill = useAppStore((s) => s.lastClosedSkillName);
  const kept = useClientIds();
  const keptSet = kept && new Set(kept);
  const reading: string[] = [];
  for (const [id, status] of Object.entries(snapshot?.history_status ?? {})) {
    if (status === "indexing" && (!keptSet || keptSet.has(id))) {
      reading.push(agentDisplayName(id));
    }
  }
  // Read the agent lists on first paint, when history completes and after each read of the
  // skills, not for each batch of uses: with 500 skills that read takes about half a second.
  const { load, retry } = useHomeListing(
    reading.length ? -1 : (snapshot?.skills_revision ?? 0),
    active && snapshot !== undefined && Boolean(kept?.length),
  );
  const { connected } = useMcpConnections();
  // A skill can be in both lists; when its page closes, focus goes back to the row that opened it.
  const [openedFrom, setOpenedFrom] = useState<"needs" | "used">("needs");

  if (!snapshot) {
    if (isLoading || !error) return <HomeSkeleton />;
    return (
      <PageShell title="Home">
        <FirstScanState error={error} onRetry={onRetry} />
      </PageShell>
    );
  }

  // Without this, Home says "No skills yet" or "Nothing needs you" about folders it never read.
  const blockedNotice = snapshot.blocked_folders.length > 0 && (
    <ScanPartialBanner snapshot={snapshot} />
  );

  // Plugin skills and history count too: a user with only plugins still has a week to report.
  if (snapshot.skills.length === 0 && snapshot.invocations.length === 0)
    return (
      <PageShell title="Home">
        {blockedNotice}
        <section aria-labelledby="home-empty-title">
          <h2 id="home-empty-title" className="text-heading font-semibold">
            No skills yet
          </h2>
          <p className="mt-1 text-small text-text-secondary">
            Add a skill and Skill Studio shows here whether your agents can see it and use it.
          </p>
          <Button className="mt-3" onClick={() => openAddSkillSheet()}>
            <Plus size={14} aria-hidden /> Add a skill
          </Button>
        </section>
      </PageShell>
    );

  const listings = (load?.data?.listings ?? []).filter(
    (row) => row.scope.scope === "global" && (!keptSet || keptSet.has(row.harness)),
  );
  const shown = new Set(kept ?? listings.map((row) => row.harness));
  const setUp = HARNESS_CATALOG.filter((row) => shown.has(row.id));
  const missing = HARNESS_CATALOG.filter((row) => !shown.has(row.id));
  const agentIds = setUp.map((row) => row.id);
  const days = dailyUses(snapshot, agentIds);
  const readable = agentsWithHistory(snapshot);
  const agents = setUp.map((row) =>
    homeAgent(
      row,
      listings.find((r) => r.harness === row.id),
      readable.has(row.id),
      days.byAgent.get(row.id),
      historyNote(snapshot, row.id),
    ),
  );
  // Only the kept agents' history counts: an agent turned off adds no use and no "unused".
  const hasHistory = agentIds.some((id) => readable.has(id));
  const incomplete: string[] = [];
  for (const id of agentIds) {
    const status = snapshot.history_status?.[id];
    if (status === "unreadable" || status === "skipped_records") {
      incomplete.push(agentDisplayName(id));
    }
  }
  const usageHeadline = incomplete.length
    ? "Usage history is incomplete"
    : reading.length
      ? "Checking for unused skills…"
      : !hasHistory
        ? agentIds.some((id) => snapshot.history_status?.[id] === "disabled")
          ? "Usage history is turned off"
          : agentIds.some((id) => snapshot.history_status?.[id] === "no_files")
            ? "No local history found"
            : "Usage review starts after the first recorded use"
        : null;
  const counts = homeCounts(snapshot, agentIds);
  const { tasks, chips } = homeAsks(counts, agents);
  const needs = homeNeeds(counts);
  // The same week as the day bars, so the list never names a use the bars leave out.
  const used = hasHistory ? mostUsed(snapshot, days.bySkill) : [];
  // Only a read that came back can say no agent has the server; until then, say nothing.
  const noServer = connected !== null && !setUp.some((row) => connected.has(row.id));
  const returnTo = (list: "needs" | "used") =>
    active && openedFrom === list ? lastClosedSkill : null;
  const openFrom = (list: "needs" | "used") => (name: string) => {
    setOpenedFrom(list);
    openSkill(name);
  };

  return (
    <PageShell title="Home">
      {blockedNotice}
      <section aria-label="Your skills at a glance" className={PAGE}>
        <div className={GRID}>
          <div className={LEAD}>
            <HomeNeeds
              usage={{ snapshot, names: counts.unused, agents: agentIds, active }}
              needs={needs}
              tasks={tasks}
              counts={chips}
              headline={cutHeadline(agents) ?? usageHeadline}
              noServer={noServer}
              updateCheck={updateCheck}
              returnTo={returnTo("needs")}
              openCount={(count, review) => {
                if (count.id === "unused") {
                  useAppStore.getState().setShowCoverage(false);
                }
                replaceFilter(count.filter);
                navigate({ kind: "skills", review });
              }}
              openSkill={openFrom("needs")}
              openNeeds={() => {
                replaceFilter(NEEDS_FILTER);
                navigate({ kind: "skills" });
              }}
              openSettings={() => navigate({ kind: "settings" })}
            />
            {incomplete.length > 0 && (
              <p className="mt-2 text-small text-text-secondary">
                We left skills available to {joinNames(incomplete)} out of the unused count because
                some history is missing.
              </p>
            )}
          </div>
          <HomeWeek
            reading={reading}
            days={hasHistory ? days : null}
            used={used}
            returnTo={returnTo("used")}
            openActivity={() => navigate({ kind: "activity" })}
            openSkill={openFrom("used")}
          />
          <HomeAgents
            agents={agents}
            missing={missing}
            showUses={agents.length > 1 && hasHistory}
            error={
              load?.error && (
                <p role="alert" className="mb-3 flex items-center gap-2 text-small text-error">
                  Couldn’t read your agents’ skill lists: {load.error}
                  <Button variant="ghost" size="xs" onClick={retry}>
                    Try again
                  </Button>
                </p>
              )
            }
            open={(harness) => navigate({ kind: "listing", scope: "global", harness })}
          />
        </div>
      </section>
    </PageShell>
  );
}
