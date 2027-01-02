// ============================================================================
// InstalledSkillLifecycleActions - deployment-owner update and removal actions
// ============================================================================

import { useState } from "react";
import { RefreshCw, Trash2 } from "lucide-react";
import {
  AlertDialog,
  AlertDialogAction,
  AlertDialogCancel,
  AlertDialogContent,
  AlertDialogDescription,
  AlertDialogFooter,
  AlertDialogHeader,
  AlertDialogTitle,
  Button,
} from "@skill-studio/ui";
import { ProjectDirectorySelect } from "./ProjectDirectorySelect";
import { ScopeToggleGroup } from "./ScopeToggleGroup";
import { useAppStore } from "../../store/appStore";
import {
  pluginUpdatedToast,
  pluginUpdateSucceeded,
  skillLifecycleScopeSelection,
  skillLifecycleScopes,
  skillRemovalAvailability,
  skillRemovalDescription,
  skillUpdateAvailability,
} from "../../lib/skill-lifecycle-target";
import type {
  SkillLifecycleScopeSelection,
  SkillRemovalPreview,
  SkillUpdateAvailability,
} from "../../lib/skill-lifecycle-target";
import type { InstallScope, SkillWithStatus } from "@skill-studio/lib";
import { useGuardedSkillUpdate } from "../../hooks/useGuardedSkillUpdate";

const ACTION_BUTTON_CLASS =
  "h-(--control-height) w-full justify-center gap-2 rounded-md px-3.5 text-body font-medium";

interface InstalledSkillLifecycleActionsProps {
  skill: SkillWithStatus;
  /** Refresh only: the plugin update shows its own toast. */
  onUpdateComplete: () => void;
  onRemoveComplete: () => void;
}

/** Every value about `installedSkill` derived purely from it and the
 * selected scope - pulled out of the component so the scope-selection and
 * removal/update-availability chain isn't also part of its own body. */
function deriveLifecycleTargets(
  installedSkill: SkillWithStatus["installed_info"],
  lifecycleScope: SkillLifecycleScopeSelection | null,
) {
  const lifecycleScopes = installedSkill ? skillLifecycleScopes(installedSkill) : [];
  const selectedLifecycleScope = installedSkill
    ? skillLifecycleScopeSelection(installedSkill, lifecycleScope)
    : null;
  const mutableProjectPaths = lifecycleScopes.flatMap((selection) =>
    selection.scope === "project" && selection.projectPath ? [selection.projectPath] : [],
  );
  const hasGlobalLifecycleScope = lifecycleScopes.some((selection) => selection.scope === "global");
  const hasProjectLifecycleScope = mutableProjectPaths.length > 0;
  const removalAvailability =
    installedSkill && selectedLifecycleScope
      ? skillRemovalAvailability(installedSkill, selectedLifecycleScope)
      : null;
  const removalPreview = removalAvailability?.available ? removalAvailability.preview : null;
  const removalDisabledReason =
    removalAvailability && !removalAvailability.available ? removalAvailability.reason : null;
  const updateAvailability = installedSkill
    ? skillUpdateAvailability(installedSkill, selectedLifecycleScope)
    : null;
  const updateDisabledReason =
    updateAvailability && !updateAvailability.available ? updateAvailability.reason : null;

  return {
    lifecycleScopes,
    selectedLifecycleScope,
    mutableProjectPaths,
    hasGlobalLifecycleScope,
    hasProjectLifecycleScope,
    removalPreview,
    removalDisabledReason,
    updateAvailability,
    updateDisabledReason,
  };
}

/** The Remove and Update `npx skills` calls, plus the busy flags they own -
 * pulled out of the component since both are the same shape (call, report
 * outcome, clear the busy flag) and neither shares state with the rest of
 * the component beyond the flag itself. */
function useSkillLifecycleMutations(
  skill: SkillWithStatus,
  removalPreview: SkillRemovalPreview | null,
  updateAvailability: SkillUpdateAvailability | null,
  onUpdateComplete: () => void,
  onRemoveComplete: () => void,
) {
  const addToast = useAppStore((state) => state.addToast);
  const removeSkill = useAppStore((state) => state.removeSkill);
  const updatePlugin = useAppStore((state) => state.updatePlugin);
  const [isRemoving, setIsRemoving] = useState(false);
  const [isUpdating, setIsUpdating] = useState(false);
  const guard = useGuardedSkillUpdate();
  const [showRemoveConfirm, setShowRemoveConfirm] = useState(false);

  const handleRemove = () => {
    setIsRemoving(true);
    if (!removalPreview) {
      setIsRemoving(false);
      return Promise.resolve();
    }
    return removeSkill(removalPreview.target)
      .then(() => {
        onRemoveComplete();
      })
      .catch((error) => {
        addToast({
          type: "error",
          title: "Couldn't remove",
          message: error instanceof Error ? error.message : "Unknown error",
        });
      })
      .finally(() => {
        setIsRemoving(false);
        setShowRemoveConfirm(false);
      });
  };

  const handleUpdate = () => {
    const installed = skill.installed_info;
    if (!updateAvailability?.available || !installed) return;
    setIsUpdating(true);
    const update =
      "plugin" in updateAvailability
        ? updatePlugin(
            updateAvailability.plugin.plugin_id,
            "Claude Code",
            updateAvailability.plugin.scope,
            updateAvailability.plugin.project_path,
          ).then((outcome) => {
            addToast(pluginUpdatedToast(updateAvailability.plugin.plugin_id, outcome));
            if (pluginUpdateSucceeded(outcome)) {
              onUpdateComplete();
            }
          })
        : guard.requestUpdate(installed, {
            scopeTarget: updateAvailability.target,
            onFinished: ({ success, error, alreadyCurrent, failure }) => {
              // The pull has its own message, with what to do next.
              if (failure === "fork-pull") return;
              addToast(
                success
                  ? {
                      type: alreadyCurrent ? "info" : "success",
                      title: alreadyCurrent
                        ? `${skill.name} is already up to date`
                        : `Updated ${skill.name}`,
                    }
                  : {
                      type: "error",
                      title: `Couldn't update ${skill.name}`,
                      message: error ?? "Update failed.",
                    },
              );
              if (success) onUpdateComplete();
            },
          });
    return update
      .catch((error) => {
        addToast({
          type: "error",
          title: "Couldn't update",
          message: error instanceof Error ? error.message : "Unknown error",
        });
      })
      .finally(() => {
        setIsUpdating(false);
      });
  };

  return {
    isRemoving,
    isUpdating: isUpdating || guard.isResolving,
    updateDialog: guard.dialog,
    showRemoveConfirm,
    setShowRemoveConfirm,
    handleRemove,
    handleUpdate,
  };
}

/** The "Manage scope" section, shown only when there's more than one mutable
 * scope to choose between. */
function LifecycleScopePicker({
  selectedLifecycleScope,
  hasGlobalLifecycleScope,
  hasProjectLifecycleScope,
  mutableProjectPaths,
  onScopeChange,
  onProjectChange,
}: {
  selectedLifecycleScope: SkillLifecycleScopeSelection;
  hasGlobalLifecycleScope: boolean;
  hasProjectLifecycleScope: boolean;
  mutableProjectPaths: string[];
  onScopeChange: (scope: InstallScope) => void;
  onProjectChange: (projectPath: string) => void;
}) {
  return (
    <div className="mb-2">
      <h4 className="m-0 mb-2 text-small font-medium text-text-secondary">Manage scope</h4>
      {hasGlobalLifecycleScope && hasProjectLifecycleScope && (
        <ScopeToggleGroup
          scope={selectedLifecycleScope.scope}
          onScopeChange={onScopeChange}
          ariaLabel="Manage scope"
        />
      )}
      {selectedLifecycleScope.scope === "project" && (
        <div className={hasGlobalLifecycleScope ? "mt-2" : undefined}>
          <ProjectDirectorySelect
            projects={mutableProjectPaths}
            value={selectedLifecycleScope.projectPath ?? undefined}
            onChange={onProjectChange}
            ariaLabel="Installed project directory"
          />
        </div>
      )}
    </div>
  );
}

/** Updates or removes the explicitly selected deployment owner for an installed skill. */
export function InstalledSkillLifecycleActions({
  skill,
  onUpdateComplete,
  onRemoveComplete,
}: InstalledSkillLifecycleActionsProps) {
  const installedSkill = skill.installed_info;
  const [lifecycleScope, setLifecycleScope] = useState<SkillLifecycleScopeSelection | null>(() =>
    installedSkill ? skillLifecycleScopeSelection(installedSkill) : null,
  );
  const {
    lifecycleScopes,
    selectedLifecycleScope,
    mutableProjectPaths,
    hasGlobalLifecycleScope,
    hasProjectLifecycleScope,
    removalPreview,
    removalDisabledReason,
    updateAvailability,
    updateDisabledReason,
  } = deriveLifecycleTargets(installedSkill, lifecycleScope);
  const {
    isRemoving,
    isUpdating,
    updateDialog,
    showRemoveConfirm,
    setShowRemoveConfirm,
    handleRemove,
    handleUpdate,
  } = useSkillLifecycleMutations(
    skill,
    removalPreview,
    updateAvailability,
    onUpdateComplete,
    onRemoveComplete,
  );

  const handleLifecycleScopeChange = (scope: InstallScope) => {
    const next = lifecycleScopes.find((selection) => selection.scope === scope);
    if (next) setLifecycleScope(next);
  };

  const handleLifecycleProjectChange = (projectPath: string) => {
    const next = lifecycleScopes.find(
      (selection) => selection.scope === "project" && selection.projectPath === projectPath,
    );
    if (next) setLifecycleScope(next);
  };

  const hasUpdateOwner = (installedSkill?.update_owner_ids.length ?? 0) > 0;

  return (
    <div className="mt-auto flex flex-col gap-2 p-5">
      {selectedLifecycleScope && lifecycleScopes.length > 1 && (
        <LifecycleScopePicker
          selectedLifecycleScope={selectedLifecycleScope}
          hasGlobalLifecycleScope={hasGlobalLifecycleScope}
          hasProjectLifecycleScope={hasProjectLifecycleScope}
          mutableProjectPaths={mutableProjectPaths}
          onScopeChange={handleLifecycleScopeChange}
          onProjectChange={handleLifecycleProjectChange}
        />
      )}
      {hasUpdateOwner && (
        <Button
          className={`${ACTION_BUTTON_CLASS} bg-accent-solid text-text-on-accent hover:bg-accent-solid-hover`}
          onClick={handleUpdate}
          disabled={isUpdating || !updateAvailability?.available}
        >
          {isUpdating ? (
            <>
              <span className="size-3.5 animate-spin rounded-full border-2 border-current border-t-transparent" />
              Updating…
            </>
          ) : (
            <>
              <RefreshCw size={16} />
              Update Skill
            </>
          )}
        </Button>
      )}
      {updateDisabledReason && hasUpdateOwner && (
        <p className="m-0 text-caption text-text-tertiary">{updateDisabledReason}</p>
      )}
      <Button
        className={`${ACTION_BUTTON_CLASS} bg-error-soft text-error-text hover:bg-error-solid hover:text-white`}
        onClick={() => setShowRemoveConfirm(true)}
        disabled={isRemoving || !removalPreview}
      >
        <Trash2 size={16} />
        Remove Skill
      </Button>
      {removalDisabledReason && (
        <p className="m-0 text-caption text-text-tertiary">{removalDisabledReason}</p>
      )}

      {updateDialog}

      <AlertDialog open={showRemoveConfirm} busy={isRemoving} onOpenChange={setShowRemoveConfirm}>
        <AlertDialogContent>
          <AlertDialogHeader>
            <AlertDialogTitle>Remove {skill.name}?</AlertDialogTitle>
            <AlertDialogDescription>
              {removalPreview ? skillRemovalDescription(removalPreview) : "Removal is unavailable."}
            </AlertDialogDescription>
          </AlertDialogHeader>
          <AlertDialogFooter>
            <AlertDialogCancel disabled={isRemoving}>Cancel</AlertDialogCancel>
            <AlertDialogAction variant="destructive" onClick={handleRemove} busy={isRemoving}>
              Confirm Remove
            </AlertDialogAction>
          </AlertDialogFooter>
        </AlertDialogContent>
      </AlertDialog>
    </div>
  );
}
