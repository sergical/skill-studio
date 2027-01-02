// ============================================================================
// useUpdateAll - runs "Update all" for the Skills list's Updates group: checks
// for local edits first, holds the rows while the batch runs, settles the
// updated ones as "Updated", and toasts the tally. Stop asks the running batch
// to finish the step it is on.
// ============================================================================

import { useState } from "react";
import type { EditLosses } from "../lib/skill-lifecycle-target";
import type { ExpectedFolder, InstalledSkill } from "@skill-studio/lib";
import { forkConflictHandOver } from "../lib/fork-conflict-prompt";
import { dotfilesToast } from "../lib/pulled-dotfiles";
import { skillLocalEdits } from "../lib/skill-api";
import {
  EditCheckFailed,
  NO_EDIT_LOSSES,
  conflictedSkillsNote,
  editCheckFailed,
  editedUpdateCopies,
  namedEditLosses,
  partitionForkableSkills,
  recordCheckedFolders,
  skipReportedUpdates,
  updateCopyKeys,
  withUpdateCopies,
} from "../lib/skill-lifecycle-target";
import { useAppStore } from "../store/appStore";
import { startUpdateAll, stopUpdateAll, useActiveUpdateAll } from "./skillBatchUpdates";
import { updateAllFailureMessage, updateAllTitle } from "./update-all";

/** `updates` are the skills that still have an update: what Update all runs on. */
export function useUpdateAll(updates: readonly InstalledSkill[]) {
  const addToast = useAppStore((state) => state.addToast);
  /**
   * The batch the edits dialog is asking about, fixed when it opened: `copies`
   * are the update copies checked for edits (by `updateCopyKey`), `edited` the
   * ones the dialog names, `checkedFolders` the folders as they were then. A
   * confirm runs on no copy outside `copies`, and the backend leaves alone a
   * folder that changed since the dialog opened.
   */
  const [prompt, setPrompt] = useState<{
    copies: ReadonlySet<string>;
    edited: ReadonlySet<string>;
    skills: InstalledSkill[];
    checkedFolders: ExpectedFolder[];
    losses: EditLosses;
  } | null>(null);
  const [isCheckingEdits, setIsCheckingEdits] = useState(false);
  const activeBatch = useActiveUpdateAll();

  const runUpdateAll = async (
    targets: readonly InstalledSkill[],
    checkedFolders: ExpectedFolder[],
    reported: ReturnType<typeof skipReportedUpdates>["reported"],
    forkNames?: ReadonlySet<string>,
    skippedNames: ReadonlySet<string> = new Set(),
  ) => {
    const { holdSkills, settleSkills, releaseSkills } = useAppStore.getState();
    // A row already updating on its own stays with that act.
    const names = holdSkills(
      targets.flatMap((skill) => (skippedNames.has(skill.name) ? [] : [skill.name])),
    );
    const held = new Set(names);
    const batch = targets.filter((skill) => held.has(skill.name));
    // `updateAllOutdatedSkills` catches every `pullFork`/`updateAllOwners`
    // rejection itself and folds it into `failures`, so this never throws.
    const tally = await startUpdateAll(batch, checkedFolders, forkNames);
    if (!tally) {
      releaseSkills(names);
      return;
    }
    const updated = new Set(tally.updated.filter((name) => !reported.names.has(name)));
    settleSkills([...updated], "Updated");
    releaseSkills(names.filter((name) => !updated.has(name)));
    const conflictNote = conflictedSkillsNote(tally.conflicted ?? []);
    const failures = updateAllFailureMessage(tally);
    const notes = (failed: string | undefined) =>
      [
        failed,
        conflictNote,
        skippedNames.size > 0 ? `Skipped ${[...skippedNames].join(", ")}` : null,
        reported.message,
      ]
        .filter(Boolean)
        .join(". ") || undefined;
    addToast({
      type:
        reported.message || tally.failures > 0 || conflictNote || tally.stopped
          ? "warning"
          : "success",
      title: updateAllTitle(tally),
      ...(failures
        ? {
            message: notes(
              `${tally.failures} ${tally.failures === 1 ? "copy was" : "copies were"} not updated`,
            ),
            details: notes(failures),
          }
        : { message: notes(undefined) }),
      ...forkConflictHandOver(tally.conflicted),
    });
    const dotfiles = dotfilesToast(tally.dotfiles);
    if (dotfiles) addToast(dotfiles);
  };

  const stop = async () => {
    try {
      await stopUpdateAll();
    } catch (error) {
      addToast({
        type: "error",
        title: "Couldn't stop Update all",
        message: error instanceof Error ? error.message : "Unknown error",
      });
    }
  };

  /**
   * Checks `batch` copy by copy and runs it, or opens the dialog on the copies that have edits.
   * `confirmedFolders` are the folders as the dialog's own check saw them, when one was confirmed.
   */
  const checkAndRun = async (
    candidates: InstalledSkill[],
    approved: ReadonlySet<string>,
    choice: { fork?: ReadonlySet<string>; skip?: ReadonlySet<string> } = {},
    confirmedFolders?: ExpectedFolder[],
  ) => {
    const { batch, reported } = skipReportedUpdates(candidates);
    if (batch.length === 0) {
      if (reported.message)
        addToast({
          type: "warning",
          title: "Source reported for malware",
          message: reported.message,
        });
      return;
    }
    setIsCheckingEdits(true);
    const checked = recordCheckedFolders(skillLocalEdits);
    const edited = await editedUpdateCopies(batch, checked.check).catch(editCheckFailed);
    setIsCheckingEdits(false);
    if (edited instanceof EditCheckFailed) {
      addToast({
        type: "error",
        title: "Couldn't check for local edits, so nothing was updated",
        message: edited.reason,
      });
      return;
    }
    if ([...edited].some((key) => !approved.has(key))) {
      setPrompt({
        copies: updateCopyKeys(candidates),
        edited,
        skills: batch.filter((skill) =>
          [...updateCopyKeys([skill])].some((key) => edited.has(key)),
        ),
        checkedFolders: checked.folders(),
        losses: checked.losses(),
      });
      return;
    }
    await runUpdateAll(
      batch,
      confirmedFolders ?? checked.folders(),
      reported,
      choice.fork,
      choice.skip,
    );
  };

  const start = () => checkAndRun([...updates], new Set());

  const closeEditsDialog = () => setPrompt(null);
  const editedSkills = prompt?.skills ?? [];
  const losses = prompt?.losses ?? NO_EDIT_LOSSES;
  const editedChoices = partitionForkableSkills(editedSkills, losses);
  const forkNames = editedChoices.forkable.map((skill) => skill.name);
  const unforkableNames = editedChoices.unforkable.map((skill) => skill.name);

  /**
   * Runs the confirmed batch on what is true now: only the checked copies that
   * still have an update, checked for edits again. A copy with edits the user
   * did not approve keeps the whole batch back and the dialog asks again.
   */
  const confirm = async (choice: { fork?: ReadonlySet<string>; skip?: ReadonlySet<string> }) => {
    if (!prompt) return;
    closeEditsDialog();
    await checkAndRun(
      withUpdateCopies(updates, prompt.copies),
      prompt.edited,
      choice,
      prompt.checkedFolders,
    );
  };

  return {
    activeBatch,
    isCheckingEdits,
    start,
    stop,
    /** The "Update will replace your edits" choice, open while `skillNames` is not empty. */
    editsPrompt: {
      skillNames: editedSkills.map((skill) => skill.name),
      canFork: forkNames.length > 0,
      unforkableSkillNames: unforkableNames,
      losses: namedEditLosses(editedSkills, losses),
      fork: (choice: "skip" | "overwrite") =>
        void confirm({
          fork: new Set(forkNames),
          skip: choice === "skip" ? new Set(unforkableNames) : undefined,
        }),
      overwrite: () => void confirm({}),
      cancel: closeEditsDialog,
    },
  };
}
