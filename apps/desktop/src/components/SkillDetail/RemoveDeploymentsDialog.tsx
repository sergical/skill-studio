// ============================================================================
// RemoveDeploymentsDialog - the confirm step for the Locations card's trash
// action. `remove_skill` works per scope, not per harness, so this names the
// scope it is about to clear rather than pretending a single harness can be
// deleted on its own.
// ============================================================================

import {
  AlertDialog,
  AlertDialogAction,
  AlertDialogCancel,
  AlertDialogContent,
  AlertDialogDescription,
  AlertDialogFooter,
  AlertDialogHeader,
  AlertDialogTitle,
} from "@skill-studio/ui";
import { useGitWarning } from "../../hooks/useGitWarning";
import {
  skillDeploymentRemovalAvailability,
  skillRemovalAvailability,
  skillRemovalDescription,
} from "../../lib/skill-lifecycle-target";
import { removeFromSkillPage } from "../SkillList/skill-removal";
import type { SkillLifecycleScopeSelection } from "../../lib/skill-lifecycle-target";
import type { Deployment, InstalledSkill } from "@skill-studio/lib";

export function RemoveDeploymentsDialog({
  skill,
  scopeLabel,
  projectPath,
  deployment,
  onClose,
  onRemoved,
}: {
  skill: InstalledSkill;
  /** "Global" or the project folder's name - what the section this came from is called. */
  scopeLabel: string;
  /** `null` for the global scope, otherwise the project directory to remove from. */
  projectPath: string | null;
  /** Exact independent Copy selected from a Locations row. */
  deployment?: Deployment;
  onClose: () => void;
  /** Leaves the skill page, when the removal takes the last copy. */
  onRemoved: () => void;
}) {
  const skillName = skill.name;
  const selection: SkillLifecycleScopeSelection = {
    skillName,
    scope: projectPath ? "project" : "global",
    projectPath,
  };
  const removalAvailability = deployment
    ? skillDeploymentRemovalAvailability(skill, deployment)
    : skillRemovalAvailability(skill, selection);

  // `park_check` takes one folder: the selected copy, else the first real folder the removal deletes.
  const checked =
    deployment ??
    (removalAvailability.available ? removalAvailability.preview.managedDeployments[0] : undefined);
  const { warning: gitWarning, isChecking } = useGitWarning(
    checked ? { deployment_id: checked.id } : null,
    "removing",
    projectPath !== null,
  );

  const handleRemove = () => {
    if (!removalAvailability.available) return;
    const { preview } = removalAvailability;
    onClose();
    removeFromSkillPage(skill, { selection, preview }, onRemoved);
  };

  return (
    <AlertDialog open onOpenChange={(open) => !open && onClose()}>
      <AlertDialogContent>
        <AlertDialogHeader>
          <AlertDialogTitle>
            Remove {skillName} from {scopeLabel}?
          </AlertDialogTitle>
          <AlertDialogDescription>
            {removalAvailability.available
              ? skillRemovalDescription(removalAvailability.preview)
              : removalAvailability.reason}
          </AlertDialogDescription>
          {gitWarning && <p className="m-0 text-small text-text-secondary">{gitWarning}</p>}
          {removalAvailability.available && (
            <ul className="max-h-40 overflow-auto font-mono text-xs break-all">
              {[
                ...removalAvailability.preview.linkedDeployments,
                ...removalAvailability.preview.otherLinks,
                ...removalAvailability.preview.managedDeployments,
              ].map((item) => (
                <li key={item.id || item.path}>{item.path}</li>
              ))}
            </ul>
          )}
        </AlertDialogHeader>
        <AlertDialogFooter>
          <AlertDialogCancel onClick={onClose}>Cancel</AlertDialogCancel>
          <AlertDialogAction
            variant="destructive"
            onClick={handleRemove}
            busy={isChecking}
            disabled={!removalAvailability.available}
          >
            Remove from {scopeLabel}
          </AlertDialogAction>
        </AlertDialogFooter>
      </AlertDialogContent>
    </AlertDialog>
  );
}
