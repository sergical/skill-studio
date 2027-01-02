// ============================================================================
// HomeView - Does anything need the user now? One card answers it; the two
// quiet rows under it open Activity and Agents.
// ============================================================================

import { Plus } from "lucide-react";
import { agentDisplayName, agentsWithHistory, HARNESS_CATALOG, joinNames } from "@skill-studio/lib";
import type { BackgroundTaskStatus, SkillSnapshot } from "@skill-studio/lib";
import { Button } from "@skill-studio/ui";
import { useActiveUpdateAll } from "../../hooks/skillBatchUpdates";
import { useClientIds } from "../../hooks/useClientRows";
import { useMcpConnections } from "../../hooks/useMcpConnections";
import { useAppStore } from "../../store/appStore";
import { ScanPartialBanner } from "../SkillList/ScanPartialBanner";
import { FirstScanState, type FirstScanStateProps } from "../SkillList/FirstScanState";
import { PageShell } from "../Shell/PageShell";
import { cutSkillCount, homeAgent, usesThisWeek } from "./home-agents";
import { homeCounts, NEEDS_FILTER } from "./home-asks";
import { HomeLinks } from "./HomeLinks";
import { HomeNeeds } from "./HomeNeeds";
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

// 60rem is as wide as Home gets: past it a row's name and its button drift too far apart to read
// as one line.
const PAGE = "flex max-w-240 flex-col gap-3";

/** Why the history cannot say which skills are unused, in one line; null when it can. */
function historyGap(snapshot: SkillSnapshot, agents: string[], hasHistory: boolean): string | null {
  const status = (id: string) => snapshot.history_status?.[id];
  const unread = agents.filter(
    (id) => status(id) === "unreadable" || status(id) === "skipped_records",
  );
  if (unread.length > 0)
    return `Some ${joinNames(unread.map(agentDisplayName))} history could not be read, so Home suggests no skill that ${unread.length === 1 ? "it reads" : "they read"} for parking.`;
  if (hasHistory) return null;
  const off = agents.filter((id) => status(id) === "disabled");
  if (off.length > 0)
    return `${joinNames(off.map(agentDisplayName))} history is turned off, so Home cannot say which skills are unused.`;
  return "No skill use recorded yet. Once there is, Home says which skills you can park.";
}

/** First-scan loading state in the loaded layout's shape, so Home fades in without a jump and
 * "No skills yet" only ever means the scan found nothing. */
function HomeSkeleton() {
  const bar = "animate-pulse rounded-xs bg-bg-tertiary motion-reduce:animate-none";
  return (
    <PageShell title="Home">
      <div className={PAGE}>
        <p
          role="status"
          aria-label="Scanning installed skills"
          className="text-body text-text-secondary"
        >
          Scanning installed skills…
        </p>
        <div aria-hidden="true" className="flex flex-col gap-4">
          <div className="flex flex-col gap-4 rounded-lg border border-border-subtle bg-bg-secondary p-4">
            <div className={`h-8 w-64 ${bar}`} />
            <div className={`h-4 w-full ${bar}`} />
            <div className={`h-4 w-full ${bar}`} />
            <div className={`h-4 w-2/3 ${bar}`} />
          </div>
          <div className={`h-4 w-1/2 ${bar}`} />
          <div className={`h-4 w-1/2 ${bar}`} />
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
  // "Update all" reads the skills after every one, so the lists wait until it ends.
  const updatingAll = useActiveUpdateAll() !== null;
  const { load, retry } = useHomeListing(
    reading.length ? -1 : (snapshot?.skills_revision ?? 0),
    active && !updatingAll && snapshot !== undefined && Boolean(kept?.length),
  );
  const { connected } = useMcpConnections();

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
  const agents = HARNESS_CATALOG.flatMap((row) =>
    shown.has(row.id)
      ? [
          homeAgent(
            row,
            listings.find((r) => r.harness === row.id),
          ),
        ]
      : [],
  );
  const agentIds = agents.map((agent) => agent.id);
  // Only the kept agents' history counts: an agent turned off adds no use and no "unused".
  const readable = agentsWithHistory(snapshot);
  const hasHistory = agentIds.some((id) => readable.has(id));
  // Only a read that came back can say no agent has the server; until then, say nothing.
  const noServer = connected !== null && !agentIds.some((id) => connected.has(id));

  return (
    <PageShell title="Home">
      {blockedNotice}
      <section aria-label="Your skills at a glance" className={PAGE}>
        <HomeNeeds
          snapshot={snapshot}
          counts={homeCounts(snapshot, agentIds)}
          agents={agents}
          active={active}
          historyGap={reading.length > 0 ? null : historyGap(snapshot, agentIds, hasHistory)}
          updateCheck={updateCheck}
          returnTo={active ? lastClosedSkill : null}
          openCount={(count) => {
            replaceFilter(count.filter);
            navigate({ kind: "skills" });
          }}
          openReview={(review) => {
            replaceFilter({ usage: "unused-30d" });
            navigate({ kind: "skills", review });
          }}
          openSkill={openSkill}
          openNeeds={() => {
            replaceFilter(NEEDS_FILTER);
            navigate({ kind: "skills" });
          }}
          connectServer={noServer ? () => navigate({ kind: "settings" }) : undefined}
        />
        <HomeLinks
          uses={hasHistory ? usesThisWeek(snapshot, agentIds) : null}
          reading={reading}
          agents={agents.map((agent) => agentDisplayName(agent.id))}
          cut={load?.data ? cutSkillCount(agents) : null}
          listError={load?.error ?? null}
          retryLists={retry}
          openActivity={() => navigate({ kind: "activity" })}
          openAgents={() => navigate({ kind: "listing" })}
        />
      </section>
    </PageShell>
  );
}
