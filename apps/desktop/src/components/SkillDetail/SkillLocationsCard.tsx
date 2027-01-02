// ============================================================================
// SkillLocationsCard - "Where it lives": one scope block per Global/project,
// each with the shared-folder accordion (if any) plus every harness's own
// entry as a flat sibling row, a scope heading when the skill
// lives in a project, and the Invocation footer (SkillInvocationFooter). Row
// rendering lives in SkillLocationScope/SkillLocationRow so this file stays
// under react-doctor's line cap.
// ============================================================================

import { useLayoutEffect, useRef } from "react";
import { Loader2 } from "lucide-react";
import { Button } from "@skill-studio/ui";
import { PageSection } from "../Shell/PageSection";
import { MaterializeRootDialog } from "../ui/MaterializeRootDialog";
import { LeftBehindDialog } from "./LeftBehindDialog";
import { MakeIndependentCopyDialog } from "./MakeIndependentCopyDialog";
import { ParkCopyDialog } from "./ParkCopyDialog";
import { TooltipControl } from "../ui/TooltipControl";
import { RemoveDeploymentsDialog } from "./RemoveDeploymentsDialog";
import type { RemovalPage } from "../SkillList/skill-removal";
import { HomeProjectSwitches, SkillLocationExceptions } from "./SkillLocationExceptions";
import { SkillInvocationFooter } from "./SkillInvocationFooter";
import { SkillLocationScope } from "./SkillLocationScope";
import { SplitSkillDialog } from "./SplitSkillDialog";
import { TurnOffForAgentDialog } from "./TurnOffForAgentDialog";
import { UninstallPluginDialog } from "./UninstallPluginDialog";
import { useLocationActions } from "./skill-location-actions";
import {
  buildInvocationFiles,
  buildScopeGroups,
  promoteToGlobal,
  scopeGroupsHaveDrift,
  titleLink,
} from "./skill-location-status";
import { scopeMarker, scopePresence } from "../../lib/skill-scope-model";
import type { InstalledSkill } from "@skill-studio/lib";

interface SkillLocationsCardProps {
  projectFolders?: string[];
  /** The repository of each of `projectFolders` that is a git worktree. */
  projectRepos?: Record<string, string>;
  skill: InstalledSkill;
  /** Opens `SkillCompareDialog` - shown as a "Compare copies" title link only when a copy has drifted. */
  onCompareCopies?: () => void;
  page: RemovalPage;
}

interface LocationActionForTitle {
  kind: "compare" | "install-again";
}

const TITLE_LINK_ACTIONS = {
  "Compare copies": { kind: "compare" },
  "Install again": { kind: "install-again" },
} satisfies Record<NonNullable<ReturnType<typeof titleLink>>, LocationActionForTitle>;

/** A small spinner after a title link's text while its action runs. The link stays enabled, so it keeps keyboard focus. */
function PendingSpinner() {
  return (
    <Loader2
      size={12}
      className="ml-1 animate-spin text-text-tertiary motion-reduce:animate-none"
      aria-label="Working"
    />
  );
}

/**
 * "Where it lives": Global first, then one block per project, each folded to
 * its own rollup dot until opened, plus the Invocation footer. A dotagents/skills.sh-managed
 * skill's shared file forks first, same rule as the SKILL.md editor, so an invocation change sticks.
 */
export function SkillLocationsCard({
  skill,
  projectFolders = [],
  projectRepos = {},
  onCompareCopies,
  page,
}: SkillLocationsCardProps) {
  const root = useRef<HTMLDivElement>(null);
  const focused = useRef<{ element: Element; key: string } | null>(null);
  useLayoutEffect(() => {
    const previous = focused.current;
    if (!previous || previous.element.isConnected || document.activeElement !== document.body)
      return;
    const slot = Array.from(
      root.current?.querySelectorAll<HTMLElement>("[data-location-switch]") ?? [],
    ).find((element) => element.dataset.locationSwitch === previous.key);
    slot?.querySelector<HTMLElement>('[role="switch"]')?.focus();
  });
  const actions = useLocationActions(skill, onCompareCopies);

  const groups = buildScopeGroups(skill);
  const files = buildInvocationFiles(groups);
  const hasDrift = scopeGroupsHaveDrift(groups);
  const link = titleLink(skill, hasDrift);
  const promote = link ? null : promoteToGlobal(groups);
  const showEyebrows = groups.some((g) => !g.isGlobal);
  const hasGlobal = groups.some((g) => g.isGlobal);
  const presence = scopePresence(skill.deployments);

  const meta = (link || promote) && (
    <>
      {link && (
        <Button
          variant="link"
          className="h-auto p-0 text-small font-normal"
          onClick={() => void actions.run(TITLE_LINK_ACTIONS[link])}
        >
          {link}
          {actions.busyKinds.includes(TITLE_LINK_ACTIONS[link].kind) && <PendingSpinner />}
        </Button>
      )}
      {promote && (
        <TooltipControl content="Copies it to ~/.agents/skills, where every project reads it.">
          <Button
            variant="link"
            className="h-auto p-0 text-small font-normal"
            onClick={() =>
              void actions.run({
                kind: "promote-global",
                source: promote.path,
                agents: promote.agents,
              })
            }
          >
            Promote to global
            {actions.busyKinds.includes("promote-global") && <PendingSpinner />}
          </Button>
        </TooltipControl>
      )}
    </>
  );

  return (
    <PageSection title="Locations" meta={meta}>
      <div
        ref={root}
        onFocusCapture={(event) => {
          const slot = event.target.closest<HTMLElement>("[data-location-switch]");
          focused.current = slot?.dataset.locationSwitch
            ? { element: event.target, key: slot.dataset.locationSwitch }
            : null;
        }}
        className="flex flex-col gap-1"
      >
        {skill.deployments.length === 0 ? (
          <p className="m-0 text-small text-text-tertiary">
            Known only from the lock file — no folder on disk.
          </p>
        ) : (
          <div className="-mx-2 flex flex-col">
            {groups.map((group) => {
              const marker = scopeMarker(presence, group);
              return (
                <div key={group.label} className="flex flex-col not-first:mt-3">
                  {showEyebrows && (
                    <span className="flex items-baseline justify-between gap-3 px-2 pb-1.5 text-small font-medium text-text-secondary">
                      {group.label}
                      {marker && (
                        <span className="font-normal tracking-normal normal-case">{marker}</span>
                      )}
                    </span>
                  )}
                  <SkillLocationScope
                    group={group}
                    showEyebrow={showEyebrows}
                    onAction={actions.run}
                  />
                  {!hasGlobal && group === groups[0] && (
                    <SkillLocationExceptions
                      group={group}
                      exceptions={(skill.exceptions ?? []).filter((by) => by.app)}
                      onAction={actions.run}
                    />
                  )}
                  {group.isGlobal && (
                    <>
                      <SkillLocationExceptions
                        group={group}
                        exceptions={skill.exceptions ?? []}
                        onAction={actions.run}
                      />
                      <HomeProjectSwitches
                        group={group}
                        groups={groups}
                        projectFolders={projectFolders}
                        projectRepos={projectRepos}
                        exceptions={skill.exceptions ?? []}
                        onAction={actions.run}
                      />
                    </>
                  )}
                </div>
              );
            })}
          </div>
        )}

        {files.length > 0 && <SkillInvocationFooter skill={skill} files={files} />}

        {actions.materializeRequest && (
          <MaterializeRootDialog
            target={actions.materializeRequest.target}
            harness={actions.materializeRequest.harness}
            harnessLabel={actions.materializeRequest.harnessLabel}
            root={actions.materializeRequest.root}
            intent={{ kind: "convert-only" }}
            onClose={actions.closeMaterializeRequest}
          />
        )}
        {actions.independentCopyRequest && (
          <MakeIndependentCopyDialog
            skillName={skill.name}
            deployment={actions.independentCopyRequest.deployment}
            scopeLabel={actions.independentCopyRequest.scopeLabel}
            onClose={actions.closeIndependentCopyRequest}
          />
        )}
        {actions.removeRequest && (
          <RemoveDeploymentsDialog
            skill={skill}
            scopeLabel={actions.removeRequest.scopeLabel}
            projectPath={actions.removeRequest.projectPath}
            deployment={actions.removeRequest.deployment}
            onClose={actions.closeRemoveRequest}
            page={page}
          />
        )}
        {actions.splitRequest && (
          <SplitSkillDialog
            skillName={skill.name}
            target={actions.splitRequest.target}
            projectPath={actions.splitRequest.projectPath}
            readers={actions.splitRequest.readers}
            rows={
              groups.find((g) => (g.projectPath ?? null) === actions.splitRequest?.projectPath)
                ?.rows ?? []
            }
            onClose={actions.closeSplitRequest}
          />
        )}
        {actions.turnOffRequest && (
          <TurnOffForAgentDialog
            skillName={skill.name}
            request={actions.turnOffRequest}
            onClose={() => actions.closeTurnOffRequest()}
            onTurnedOff={actions.closeTurnOffRequest}
            onOffEverywhere={({ shared, scopeLabel, projectPath }) => {
              actions.closeTurnOffRequest();
              void actions.run({ kind: "park", deployment: shared, scopeLabel, projectPath });
            }}
          />
        )}
        {actions.parkRequest && (
          <ParkCopyDialog
            skillName={skill.name}
            deployment={actions.parkRequest.deployment}
            scopeLabel={actions.parkRequest.scopeLabel}
            onClose={() => actions.closeParkRequest()}
            onParked={() => actions.closeParkRequest(true)}
          />
        )}
        {actions.leftBehindRequest && (
          <LeftBehindDialog
            skillName={skill.name}
            choice={actions.leftBehindRequest.choice}
            pair={actions.leftBehindRequest.pair}
            onClose={actions.closeLeftBehindRequest}
          />
        )}
        {actions.pluginUninstallRequest && (
          <UninstallPluginDialog
            deployment={actions.pluginUninstallRequest}
            onClose={actions.closePluginUninstallRequest}
          />
        )}
      </div>
    </PageSection>
  );
}
