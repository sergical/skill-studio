import { FirstScanState, type FirstScanStateProps } from "../SkillList/FirstScanState";
// ============================================================================
// SkillsView - The unified, filterable skill list. Replaces SkillsScopeView,
// PluginSkillsView, SkillCoverageView, and SkillIssuesView: the sidebar holds
// places, this view holds filters (scope, harness, source, attention, query).
// ============================================================================

import { useState } from "react";
import type { ReviewGroup } from "../../hooks/useUsageReview";
import { PageShell } from "../Shell/PageShell";
import { SkillCoverageMatrix } from "../Coverage/SkillCoverageMatrix";
import { ScanPartialBanner } from "./ScanPartialBanner";
import { UsageReview } from "./UsageReview";
import { SkillListTable } from "./SkillListTable";
import { deploymentForScope } from "./skill-list-deployment";
import type { SortMode } from "../../lib/skill-list-sort";
import { SkillListActiveFilters, SkillListFilterBar } from "./SkillListFilterBar";
import { useProjectFolderActions } from "../../hooks/useProjectFolderActions";
import { useClientIds } from "../../hooks/useClientRows";
import { attentionBySkill, attentionCounts, attentionIssues } from "@skill-studio/lib";
import { applySkillListFilter, isProjectScope, skillForCoverageScope } from "@skill-studio/lib";
import { skillsPageRows, usesIn30DaysBySkill } from "@skill-studio/lib";
import type { InstalledSkill, SkillSnapshot } from "@skill-studio/lib";
import { useAppStore } from "../../store/appStore";

interface SkillsViewProps extends FirstScanStateProps {
  snapshot: SkillSnapshot | undefined;
  onSelectSkill: (name: string, deploymentPath?: string) => void;
  /** Whether Skills is the view on screen right now - `false` while it's kept mounted but hidden
   * behind an open skill's page, so its window-level keyboard shortcuts stay off. */
  active: boolean;
}

/**
 * The unified, filterable skill list. Holds no filter state of its own -
 * scope, harness, source, attention, query, and the coverage toggle all live in
 * the store's `skillListFilter`/`showCoverage`, so opening a skill and
 * coming back never loses them.
 */

const SKILLS_SCOPE = "Skill folders on this Mac. Skills that MCP servers serve are not shown.";
export function SkillsView({
  snapshot,
  onSelectSkill,
  active,
  isLoading,
  error,
  onRetry,
}: SkillsViewProps) {
  const filter = useAppStore((state) => state.skillListFilter);
  const setSkillListFilter = useAppStore((state) => state.setSkillListFilter);
  const resetSkillListFilter = useAppStore((state) => state.resetSkillListFilter);
  const showCoverage = useAppStore((state) => state.showCoverage);
  const setShowCoverage = useAppStore((state) => state.setShowCoverage);
  const [sort, setSort] = useState<SortMode>("name");
  const [group, setGroup] = useState<ReviewGroup>(() => {
    const view = useAppStore.getState().activeView;
    return view.kind === "skills" ? (view.review ?? "all") : "all";
  });
  const [reviewing, setReviewing] = useState(true);
  const review =
    filter.usage === "unused-30d" && filter.scope !== "parked"
      ? { active: reviewing, select: setReviewing }
      : undefined;
  if (!review && group !== "all") setGroup("all");
  const selectedSkillName = useAppStore((state) =>
    state.activeView.kind === "skill" ? state.activeView.name : null,
  );
  const lastClosedSkillName = useAppStore((state) => state.lastClosedSkillName);
  const userAddedProjects = useAppStore((state) => state.userAddedProjects);
  const excludedProjects = useAppStore((state) => state.excludedProjects);
  const openAddSkillSheet = useAppStore((state) => state.openAddSkillSheet);
  const { addProject, stopTracking } = useProjectFolderActions();
  const kept = useClientIds();

  const excludedProjectSet = new Set(excludedProjects);
  const projects = Array.from(
    new Set([...userAddedProjects, ...(snapshot?.projects ?? [])]),
  ).filter((path) => !excludedProjectSet.has(path));

  const allSkills = snapshot?.skills ?? [];
  const issues = attentionIssues(allSkills);
  // Home counts a plugin-only skill with an update or hidden code, so the list shows it too.
  const listedSkills = skillsPageRows(allSkills);
  const attention = attentionBySkill(listedSkills, issues);
  const allByName = new Map(allSkills.map((skill) => [skill.name, skill]));
  // The skill with its plugin copies: the row's agent icons, the agent filter and the coverage grid
  // all read it, so they agree on which agents read a skill.
  const readerOf = (skill: InstalledSkill) => allByName.get(skill.name) ?? skill;
  const matches = applySkillListFilter(listedSkills, filter, issues, snapshot, kept, readerOf);
  // Each category's count under every other filter, so a pick says how many it will list.
  const attentionTotals = attentionCounts(
    attention,
    applySkillListFilter(
      listedSkills,
      { ...filter, attention: undefined },
      issues,
      snapshot,
      kept,
      readerOf,
    ),
  );
  const listedByName = new Map(listedSkills.map((skill) => [skill.name, skill]));
  const deploymentPathForSkill = ({ name }: InstalledSkill) => {
    const skill = listedByName.get(name);
    return skill && deploymentForScope(skill, filter.scope, filter.harness, readerOf(skill));
  };

  /** Adds a project via the shared hook, then switches the scope to it. */
  const handleAddProject = async () => {
    const added = await addProject();
    if (added) setSkillListFilter({ scope: { project: added } });
  };

  const scoped = group !== "all" && review?.active && !showCoverage;
  const title = scoped ? "Usage review" : filter.scope === "parked" ? "Parked" : "Skills";

  if (!snapshot) {
    return (
      <PageShell title={title}>
        <FirstScanState isLoading={isLoading} error={error} onRetry={onRetry} />
      </PageShell>
    );
  }

  return (
    <PageShell
      title={title}
      subtitle={scoped ? undefined : SKILLS_SCOPE}
      parent={scoped ? { label: "Skills", onClick: resetSkillListFilter } : undefined}
      toolbar={
        !scoped && (
          <SkillListFilterBar
            filter={filter}
            onChange={setSkillListFilter}
            projects={projects}
            onAddProject={handleAddProject}
            onRemoveProject={stopTracking}
            review={review}
            showCoverage={showCoverage}
            onToggleCoverage={setShowCoverage}
            resultCount={matches.length}
            attentionCounts={attentionTotals}
            sort={sort}
            onSortChange={setSort}
            snapshot={snapshot}
          />
        )
      }
    >
      {!scoped && (
        <SkillListActiveFilters
          filter={filter}
          onChange={setSkillListFilter}
          onReset={resetSkillListFilter}
        />
      )}
      {snapshot?.scan_partial && (
        <ScanPartialBanner
          observations={snapshot.scan_observations}
          unreadLocationCount={snapshot.unread_roots.length}
        />
      )}
      {showCoverage ? (
        <SkillCoverageMatrix
          skills={matches.map((skill) => skillForCoverageScope(readerOf(skill), filter.scope))}
          onSelectSkill={onSelectSkill}
          deploymentPathForSkill={deploymentPathForSkill}
        />
      ) : review?.active && listedSkills.length > 0 ? (
        <UsageReview
          key={group}
          resetKey={JSON.stringify([sort, filter])}
          group={group}
          onAll={() => setGroup("all")}
          onList={() => {
            setGroup("all");
            setReviewing(false);
          }}
          skills={matches}
          snapshot={snapshot}
          agents={kept}
          sort={sort}
          active={active}
          initialKey={lastClosedSkillName}
          onClearFilters={resetSkillListFilter}
          onOpen={(skill) => onSelectSkill(skill.name, deploymentPathForSkill(skill))}
        />
      ) : (
        <SkillListTable
          scope={filter.scope}
          skills={matches}
          usesBySkill={usesIn30DaysBySkill(snapshot.invocations, kept)}
          attention={attention}
          attentionFilter={filter.attention}
          sort={sort}
          onSelectSkill={onSelectSkill}
          selectedSkillName={selectedSkillName}
          initialCursorSkillName={lastClosedSkillName}
          active={active}
          deploymentPathForSkill={deploymentPathForSkill}
          packProjectPath={isProjectScope(filter.scope) ? filter.scope.project : null}
          hasAnySkills={listedSkills.length > 0}
          onClearFilters={resetSkillListFilter}
          onAddSkill={() => openAddSkillSheet()}
          resetKey={JSON.stringify(filter)}
          latestSkill={(name) => listedByName.get(name)}
          readerSkill={(name) => allByName.get(name)}
        />
      )}
    </PageShell>
  );
}
