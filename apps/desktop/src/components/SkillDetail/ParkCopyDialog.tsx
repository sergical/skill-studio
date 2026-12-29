// ============================================================================
// ParkCopyDialog - the confirm step for parking a project copy. The folder
// moves out of the repository into ~/.agents/skills-parked, so the dialog
// warns when git tracks it (the move shows as deleted files).
// ============================================================================

import { useState } from "react";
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
import { homeRelativePath } from "@skill-studio/lib";
import type { Deployment } from "@skill-studio/lib";
import { useGitWarning } from "../../hooks/useGitWarning";
import { useAppStore } from "../../store/appStore";
import { parkedCopyToast } from "./skill-agent-off-model";

export function ParkCopyDialog({
  skillName,
  deployment,
  scopeLabel,
  onClose,
  onParked,
}: {
  skillName: string;
  deployment: Deployment;
  /** The project's block name on the card, e.g. "Project · web". */
  scopeLabel: string;
  onClose: () => void;
  onParked: () => void;
}) {
  const [isParking, setIsParking] = useState(false);
  const addToast = useAppStore((state) => state.addToast);
  const parkSkill = useAppStore((state) => state.parkSkill);
  const { warning: gitWarning, isChecking } = useGitWarning(
    { deployment_id: deployment.id },
    "parking",
    true,
  );

  const handlePark = () => {
    setIsParking(true);
    parkSkill({ deployment_id: deployment.id })
      .then(({ open_sessions }) => {
        const toast = parkedCopyToast(skillName, deployment, open_sessions);
        if (toast) addToast(toast);
        onParked();
      })
      .catch((err) => {
        addToast({
          type: "error",
          title: "Couldn't park skill",
          message: err instanceof Error ? err.message : "Unknown error",
        });
      })
      .finally(() => setIsParking(false));
  };

  return (
    <AlertDialog open busy={isParking} onOpenChange={(open) => !open && onClose()}>
      <AlertDialogContent>
        <AlertDialogHeader>
          <AlertDialogTitle>
            Park {skillName} in {scopeLabel}?
          </AlertDialogTitle>
          <AlertDialogDescription>
            This moves {homeRelativePath(deployment.path)} out of the project into
            ~/.agents/skills-parked, so every agent stops loading it. Turn it on again to move it
            back.
          </AlertDialogDescription>
          {gitWarning && <p className="m-0 text-small text-text-secondary">{gitWarning}</p>}
        </AlertDialogHeader>
        <AlertDialogFooter>
          <AlertDialogCancel onClick={onClose} disabled={isParking}>
            Cancel
          </AlertDialogCancel>
          <AlertDialogAction onClick={handlePark} busy={isParking || isChecking}>
            Park
          </AlertDialogAction>
        </AlertDialogFooter>
      </AlertDialogContent>
    </AlertDialog>
  );
}
