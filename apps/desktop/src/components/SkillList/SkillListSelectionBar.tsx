// ============================================================================
// SkillListSelectionBar - The docked bar on Skills that appears once
// any row is checked. One skill: its name, its fix, Open, then the other
// actions. Several: the count and the bulk actions (Park/Unpark, Invocation,
// Update, Pack, Remove). Pack writes the selected skills into a new folder
// laid out as a pack (PackExportDialog). Each bulk action runs the single-skill call on every
// selected skill it applies to (see skill-bulk-actions.ts); a button that
// applies to none is disabled and its tooltip says why.
// ============================================================================

import { useState } from "react";
import { save } from "@tauri-apps/plugin-dialog";
import type { ReactNode } from "react";
import { ChevronDown } from "lucide-react";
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
import { homeRelativePath, isProjectScope } from "@skill-studio/lib";
import type { InstalledSkill, SkillListFilterScope } from "@skill-studio/lib";
import { PackExportDialog } from "../Packs/PackExportDialog";
import { INVOCATION_POLICY_OPTIONS } from "../SkillDetail/skill-location-status";
import { MenuControl, MenuItem } from "../ui/MenuControl";
import { TooltipControl } from "../ui/TooltipControl";
import {
  bulkDisabledReason,
  describeSkipped,
  listedRemovals,
  planBulkAction,
} from "./skill-bulk-actions";
import type { BulkAction } from "./skill-bulk-actions";
import { UpdateOverwritesEditsDialog } from "../SkillDetail/UpdateOverwritesEditsDialog";
import { useSkillBulkActions } from "./useSkillBulkActions";

interface SkillListSelectionBarProps {
  /** What the owning list shows. Remove takes only the copies in it, and Pack takes each skill's
   * copy from its project, or else from the home folder. */
  scope: SkillListFilterScope;
  /** The skills whose rows are checked, in list order. */
  selectedSkills: InstalledSkill[];
  /** The skill with its plugin copies, which its row leaves out. */
  readerSkill?: (name: string) => InstalledSkill | undefined;
  /** The one button the skill's row offers, `null` when it has none of its own. */
  fixFor: (skill: InstalledSkill) => string | null;
  onCancel: () => void;
  /** Called after a bulk action; the caller clears the selection unless `hadFailures`. */
  onActionFinished: (hadFailures: boolean) => void;
  /** Runs one skill's fix, named by `RowState.action`. */
  onAct: (label: string, skill: InstalledSkill) => void;
  onOpen: (skill: InstalledSkill) => void;
}

const BAR_BUTTON_CLASS = "rounded-sm px-2 text-text-secondary";

/**
 * A bar button; when `disabledReason` is set it is disabled and a tooltip gives the reason. While
 * any bar action runs every button is disabled, and the one that started it spins in place.
 */
function BarButton({
  disabledReason,
  running,
  kind,
  onClick,
  children,
  className,
}: {
  disabledReason: string | null;
  running: BulkAction["kind"] | null;
  kind?: BulkAction["kind"];
  onClick: () => void;
  children: ReactNode;
  className?: string;
}) {
  const button = (
    <Button
      variant="outline"
      size="sm"
      className={className ?? BAR_BUTTON_CLASS}
      onClick={onClick}
      busy={kind === undefined ? undefined : running === kind}
      disabled={running !== null || disabledReason !== null}
    >
      {children}
    </Button>
  );
  if (disabledReason === null) return button;
  return (
    <TooltipControl content={disabledReason}>
      <span className="inline-flex">{button}</span>
    </TooltipControl>
  );
}

export function SkillListSelectionBar({
  selectedSkills,
  readerSkill,
  fixFor,
  onCancel,
  onActionFinished,
  onAct,
  onOpen,
  scope,
}: SkillListSelectionBarProps) {
  const [confirmingRemove, setConfirmingRemove] = useState(false);
  const [packing, setPacking] = useState<{
    skills: string[];
    dir: string;
    projectPath: string | null;
  } | null>(null);

  // The pack folder must be new: the save panel asks for a name and a place.
  const handlePack = async () => {
    const dir = await save({ title: "Name the new pack folder", defaultPath: "my-skills" });
    if (!dir) return;
    setPacking({
      skills: selectedSkills.map((skill) => skill.name),
      dir,
      projectPath: isProjectScope(scope) ? scope.project : null,
    });
  };
  const { running, progress, run, updatePrompt } = useSkillBulkActions(
    onActionFinished,
    readerSkill,
  );
  const busy = running !== null;

  const parkPlan = planBulkAction(selectedSkills, { kind: "park" });
  const unparkPlan = planBulkAction(selectedSkills, { kind: "unpark" });
  const invocationAction: BulkAction = { kind: "invocation", policy: "both" };
  const invocationPlan = planBulkAction(selectedSkills, invocationAction);
  const updatePlan = planBulkAction(selectedSkills, { kind: "update" });
  const removeAction: BulkAction = { kind: "remove", scope };
  const removePlan = planBulkAction(selectedSkills, removeAction);

  const invocationDisabled = bulkDisabledReason(invocationAction, invocationPlan);
  const showPark = parkPlan.applicable.length > 0 || unparkPlan.applicable.length === 0;
  const showUnpark = unparkPlan.applicable.length > 0;

  const single = selectedSkills.length === 1 ? selectedSkills[0] : null;
  const fix = single && fixFor(single);
  const count = (n: number) => (single ? "" : ` ${n}`);

  const handleConfirmRemove = () => {
    setConfirmingRemove(false);
    void run(removeAction, selectedSkills);
  };

  return (
    // A zero-height wrapper so the sticky bar never reserves flow space of its own - checking a
    // row must not push any other row down. `sticky bottom-4` then docks the bar to the bottom of
    // the scroll area without an enter transition.
    <div className="pointer-events-none sticky inset-x-0 bottom-4 z-10 flex h-0 items-end justify-center">
      <div
        role="group"
        aria-label="Selected skills"
        className="pointer-events-auto flex h-9 max-w-[calc(100%-2rem)] items-center gap-1.5 rounded-md border border-border bg-bg-secondary px-2 shadow"
      >
        <span className="min-w-0 truncate px-1 text-small whitespace-nowrap text-text-secondary tabular-nums">
          {single?.name ?? `${selectedSkills.length} selected`}
        </span>
        <span role="status" className="sr-only">
          {progress ?? ""}
        </span>
        {single && fix && (
          <Button
            size="sm"
            className="rounded-sm px-2"
            disabled={busy}
            onClick={() => {
              onAct(fix, single);
              onCancel();
            }}
          >
            {fix}
          </Button>
        )}
        {single && (
          <BarButton running={running} disabledReason={null} onClick={() => onOpen(single)}>
            Open
          </BarButton>
        )}
        {showPark && (
          <BarButton
            running={running}
            kind="park"
            disabledReason={bulkDisabledReason({ kind: "park" }, parkPlan)}
            onClick={() => void run({ kind: "park" }, selectedSkills)}
          >
            Park{count(parkPlan.applicable.length)}
          </BarButton>
        )}
        {showUnpark && fix !== "Unpark" && (
          <BarButton
            running={running}
            kind="unpark"
            disabledReason={bulkDisabledReason({ kind: "unpark" }, unparkPlan)}
            onClick={() => void run({ kind: "unpark" }, selectedSkills)}
          >
            Unpark{count(unparkPlan.applicable.length)}
          </BarButton>
        )}
        {invocationDisabled !== null || busy ? (
          <BarButton
            running={running}
            kind="invocation"
            disabledReason={invocationDisabled}
            onClick={() => undefined}
          >
            Invocation
            <ChevronDown size={12} />
          </BarButton>
        ) : (
          <MenuControl
            align="end"
            triggerAriaLabel={`Set invocation on ${invocationPlan.applicable.length} skills`}
            triggerClassName="inline-flex h-7 cursor-pointer items-center gap-1 rounded-sm border border-border bg-transparent px-2 text-small text-text-secondary hover:bg-bg-hover"
            trigger={
              <>
                Invocation
                <ChevronDown size={12} />
              </>
            }
          >
            {INVOCATION_POLICY_OPTIONS.map((option) => (
              <MenuItem
                key={option.value}
                onClick={() =>
                  void run({ kind: "invocation", policy: option.value }, selectedSkills)
                }
              >
                {option.label}
              </MenuItem>
            ))}
          </MenuControl>
        )}
        {fix !== "Update" && updatePlan.applicable.length > 0 && (
          <BarButton
            running={running}
            kind="update"
            disabledReason={bulkDisabledReason({ kind: "update" }, updatePlan)}
            onClick={() => void run({ kind: "update" }, selectedSkills)}
          >
            Update{count(updatePlan.applicable.length)}
          </BarButton>
        )}
        <BarButton running={running} disabledReason={null} onClick={() => void handlePack()}>
          Pack
        </BarButton>
        <BarButton
          running={running}
          disabledReason={bulkDisabledReason(removeAction, removePlan)}
          onClick={() => setConfirmingRemove(true)}
          className="rounded-sm px-2 text-error"
        >
          Remove
        </BarButton>
        <span aria-hidden="true" className="mx-0.5 h-4 w-px bg-border" />
        <Button
          variant="outline"
          size="sm"
          className="rounded-sm text-text-tertiary"
          onClick={onCancel}
          disabled={busy}
        >
          Cancel
        </Button>
      </div>

      {packing && (
        <PackExportDialog
          skills={packing.skills}
          dir={packing.dir}
          projectPath={packing.projectPath}
          onClose={() => setPacking(null)}
        />
      )}

      <UpdateOverwritesEditsDialog
        skillNames={updatePrompt?.skillNames ?? []}
        isBulk
        canFork={updatePrompt?.canFork ?? true}
        unforkableSkillNames={updatePrompt?.unforkableSkillNames ?? []}
        losses={updatePrompt?.losses ?? []}
        onFork={(choice) => updatePrompt?.fork(choice)}
        onOverwrite={() => updatePrompt?.overwrite()}
        onCancel={() => updatePrompt?.cancel()}
      />

      <AlertDialog open={confirmingRemove} onOpenChange={setConfirmingRemove}>
        <AlertDialogContent>
          <AlertDialogHeader>
            <AlertDialogTitle>
              Remove {removePlan.applicable.length} skill
              {removePlan.applicable.length === 1 ? "" : "s"}?
            </AlertDialogTitle>
            <AlertDialogDescription>
              This removes these folders and the links to them. Separate copies elsewhere stay. You
              can undo this.
            </AlertDialogDescription>
          </AlertDialogHeader>
          <ul className="m-0 max-h-48 list-none overflow-y-auto p-0 text-small text-text-primary">
            {removePlan.applicable.map((skill) => (
              <li key={skill.name}>
                {skill.name}
                {listedRemovals(skill, scope).flatMap(({ preview }) =>
                  preview.managedDeployments.map(({ id, path }) => (
                    <span key={id} className="block break-all text-text-tertiary">
                      {homeRelativePath(path)}
                    </span>
                  )),
                )}
              </li>
            ))}
          </ul>
          {removePlan.skipped.length > 0 && (
            <div className="text-small text-text-tertiary">
              <p className="m-0">Skipped ({describeSkipped(removePlan.skipped)}):</p>
              <ul className="m-0 max-h-32 list-none overflow-y-auto p-0">
                {removePlan.skipped.map(({ skill, reason }) => (
                  <li key={skill.name}>
                    {skill.name} · {reason}
                  </li>
                ))}
              </ul>
            </div>
          )}
          <AlertDialogFooter>
            <AlertDialogCancel>Cancel</AlertDialogCancel>
            <AlertDialogAction
              variant="destructive"
              onClick={handleConfirmRemove}
              disabled={removePlan.applicable.length === 0}
            >
              Remove {removePlan.applicable.length}
            </AlertDialogAction>
          </AlertDialogFooter>
        </AlertDialogContent>
      </AlertDialog>
    </div>
  );
}
