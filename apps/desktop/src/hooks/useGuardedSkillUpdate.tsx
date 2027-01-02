// ============================================================================
// useGuardedSkillUpdate - the one entry point for updating a single skill.
// Every single-skill Update button goes through `requestUpdate`, so an update
// that would replace local edits always asks first:
// fork and merge, overwrite, or cancel.
// ============================================================================

import { useEffect, useRef, useState } from "react";
import { ask } from "../lib/confirm-dialog";
import { forkSkill, pullForkUpstream, skillLocalEdits, updateSkill } from "../lib/skill-api";
import { updatePluginInstall } from "./skillBatchUpdates";
import {
  EditCheckFailed,
  ForkPullError,
  editCheckFailed,
  forkEditedAndUpdate,
  forkKeepsEdits,
  forkableDeployment,
  lifecycleTargetForPark,
  namedEditLosses,
  pluginFailureToast,
  pullForkAndUpdatePlugins,
  pullUpstreamToast,
  recordCheckedFolders,
  skillUpdateToast,
  skillsWithLocalEdits,
  updateSkillOwners,
} from "../lib/skill-lifecycle-target";
import type { EditLosses } from "../lib/skill-lifecycle-target";
import type { ExpectedFolder, InstalledSkill, LifecycleTarget } from "@skill-studio/lib";
import { behindDotfiles, dotfilesToast } from "../lib/pulled-dotfiles";
import { useAppStore } from "../store/appStore";
import { UpdateOverwritesEditsDialog } from "../components/SkillDetail/UpdateOverwritesEditsDialog";

function canForkPending({ skill, scopeTarget, losses }: PendingUpdate): boolean {
  const deployment = forkableDeployment(skill);
  if (!deployment || !forkKeepsEdits(skill, losses)) return false;
  return !scopeTarget || scopeTarget.owner_id === deployment.owner_id;
}

async function approveReportedUpdate(skill: InstalledSkill, ownerId?: string | null) {
  const reported = (skill.update_owners ?? []).filter(
    (update) => update.reported_source && (!ownerId || update.owner_id === ownerId),
  );
  if (!reported.length) return [];
  const why = [...new Set(reported.map((update) => update.reported_source))].join(" ");
  const confirmed = await ask(`${why} Only update if you have checked what it does.`, {
    title: `Update ${skill.name} anyway?`,
    kind: "warning",
    okLabel: "Update anyway",
    cancelLabel: "Cancel",
  });
  return confirmed ? reported.map((update) => update.owner_id) : null;
}

interface PendingUpdate {
  approved: string[];
  skill: InstalledSkill;
  overwrite: () => Promise<void>;
  /** The folders the edit check saw, so a copy edited while the dialog is open is left alone. */
  checkedFolders: ExpectedFolder[];
  losses: EditLosses;
  /** Set when the update covers one owner only; the fork then replaces that owner alone. */
  scopeTarget?: LifecycleTarget;
  /** The request's options, so a fork-and-update reports the same way an overwrite does. */
  options: UpdateRequestOptions;
}

/** How a single-owner update ended, for callers that report it their own way. */
export type UpdateFinish =
  | { success: true; alreadyCurrent?: boolean; error?: string; failure?: never }
  | { success: false; alreadyCurrent?: boolean; error?: string; failure?: "fork-pull" };

interface UpdateRequestOptions {
  /** Update this one owner instead of every owner of the skill. */
  scopeTarget?: LifecycleTarget;
  /**
   * Called with the outcome of the update, after the dialog (when one opened) was confirmed;
   * never called when the user cancels. For a `scopeTarget` update the hook then leaves the
   * reporting to the caller; otherwise it toasts first.
   */
  onFinished?: (finish: UpdateFinish) => void | Promise<void>;
  /** Leave the skill's plugin installs alone; the caller updates them after `onFinished`. */
  skipPlugins?: boolean;
}

/**
 * `requestUpdate(skill, options)` updates the skill right away when it has no
 * local edits, and otherwise opens the dialog. The hook owns the update
 * commands, so no caller can reach them without the check. Render `dialog`
 * once next to the buttons.
 */
export function useGuardedSkillUpdate() {
  const addToast = useAppStore((state) => state.addToast);
  // One question per edited skill: a second row's check can finish while the first is still asked.
  const [questions, setQuestions] = useState<readonly PendingUpdate[]>([]);
  const pending = questions[0] ?? null;
  const nextQuestion = () => setQuestions((waiting) => waiting.slice(1));
  const [resolvingSkills, setResolvingSkills] = useState<ReadonlySet<string>>(new Set());
  const updating = useRef(new Set<string>());
  /** `pullLatest`'s callers waiting to hear how their update ended, by skill name. */
  const settlers = useRef(new Map<string, (ok: boolean) => void>());
  const settle = (name: string, ok: boolean) => {
    settlers.current.get(name)?.(ok);
    settlers.current.delete(name);
  };
  const life = useRef({ closed: false });
  // A page that closes takes its dialog with it: a pull that waits on that dialog, or on the
  // edits check that would open it, ends as cancelled. A pull already running settles itself.
  useEffect(() => {
    const state = life.current;
    const waiting = settlers.current;
    const running = updating.current;
    state.closed = false;
    return () => {
      state.closed = true;
      for (const [name, onSettled] of waiting) {
        if (running.has(name)) continue;
        onSettled(false);
        waiting.delete(name);
      }
    };
  }, []);

  const overwriteFor =
    (
      skill: InstalledSkill,
      { scopeTarget, onFinished, skipPlugins }: UpdateRequestOptions,
      checkedFolders: ExpectedFolder[],
      approved: string[],
    ) =>
    async () => {
      if (scopeTarget) {
        let finish: UpdateFinish;
        try {
          const result = await updateSkill(
            scopeTarget,
            checkedFolders,
            approved.includes(scopeTarget.owner_id ?? ""),
          );
          finish = {
            success: result.success,
            alreadyCurrent: result.alreadyCurrent,
          };
        } catch (error) {
          finish = {
            success: false,
            error:
              error instanceof Error ? error.message : "Update failed without an error message.",
          };
        }
        await onFinished?.(finish);
        return;
      }
      const summary = await updateSkillOwners(
        skill,
        (target) => updateSkill(target, checkedFolders, approved.includes(target.owner_id ?? "")),
        skipPlugins ? undefined : updatePluginInstall,
      );
      addToast(skillUpdateToast(skill.name, summary));
      await onFinished?.({
        success: summary.failures.length === 0,
        alreadyCurrent: summary.attempted > 0 && summary.alreadyCurrent === summary.attempted,
        error: summary.failures.map((failure) => failure.message).join("; "),
      });
    };

  const requestUpdate = async (skill: InstalledSkill, options: UpdateRequestOptions = {}) => {
    const { scopeTarget } = options;
    const approved = await approveReportedUpdate(skill, scopeTarget?.owner_id);
    if (!approved) {
      settle(skill.name, false);
      return;
    }
    const checked = recordCheckedFolders((targets) => skillLocalEdits(targets, approved));
    const edited = await skillsWithLocalEdits(
      [skill],
      checked.check,
      scopeTarget ? () => [scopeTarget] : undefined,
    ).catch(editCheckFailed);
    if (edited instanceof EditCheckFailed) {
      const message = `Couldn't check ${skill.name} for local edits, so it was not updated. ${edited.reason}`;
      // A `scopeTarget` caller reports the outcome itself, as it does for the update.
      if (!scopeTarget) addToast({ type: "error", title: "Couldn't update", message });
      await options.onFinished?.({ success: false, error: message });
      return;
    }
    const checkedFolders = checked.folders();
    const overwrite = overwriteFor(skill, options, checkedFolders, approved);
    if (edited.length > 0) {
      const losses = checked.losses();
      const question = { approved, skill, overwrite, checkedFolders, losses, scopeTarget, options };
      setQuestions((waiting) => [...waiting, question]);
      return;
    }
    await overwrite();
  };

  const resolve = async (title: string, run: (update: PendingUpdate) => Promise<void>) => {
    const update = pending;
    if (!update) return;
    nextQuestion();
    setResolvingSkills((names) => new Set(names).add(update.skill.name));
    updating.current.add(update.skill.name);
    try {
      await run(update);
    } catch (error) {
      addToast({
        type: "error",
        title,
        message: error instanceof Error ? error.message : "Unknown error",
      });
      settle(update.skill.name, false);
    }
    updating.current.delete(update.skill.name);
    setResolvingSkills((names) => {
      const next = new Set(names);
      next.delete(update.skill.name);
      return next;
    });
  };

  const overwrite = () => resolve("Couldn't update", (update) => update.overwrite());

  const forkAndUpdate = () =>
    resolve("Couldn't fork and update", async (update) => {
      const { skill, scopeTarget, options, checkedFolders, approved } = update;
      const { pull, others, plugins } = await forkEditedAndUpdate(
        skill,
        {
          fork: forkSkill,
          pullFork: (target) =>
            pullForkUpstream(target, approved.includes(forkableDeployment(skill)?.owner_id ?? "")),
          updateOwner: (target) =>
            updateSkill(target, checkedFolders, approved.includes(target.owner_id ?? "")),
          updatePluginInstall: options.skipPlugins ? undefined : updatePluginInstall,
        },
        { updateOthers: scopeTarget === undefined },
      ).catch(async (error) => {
        await options.onFinished?.({
          success: false,
          failure: error instanceof ForkPullError ? "fork-pull" : undefined,
          error: error instanceof Error ? error.message : String(error),
        });
        throw error;
      });
      addToast(pullUpstreamToast(skill.name, pull));
      const behind = behindDotfiles(skill.name, pull);
      const dotfiles = dotfilesToast(behind && [behind]);
      if (dotfiles) addToast(dotfiles);
      const updatedName = pull.draft ? `${skill.name}'s other copies` : skill.name;
      if (others.attempted > 0) addToast(skillUpdateToast(updatedName, others));
      for (const failure of plugins?.failures ?? []) {
        addToast(pluginFailureToast(failure));
      }
      const failures = [...others.failures, ...(plugins?.failures ?? [])].map(
        (failure) => failure.message,
      );
      if (pull.draft) failures.unshift("Your edits overlap upstream's. The fork is unchanged.");
      const error = failures.join("; ");
      await options.onFinished?.(
        pull.draft
          ? { success: false, failure: "fork-pull", error }
          : { success: failures.length === 0, error },
      );
    });

  const dialog = (
    <UpdateOverwritesEditsDialog
      skillNames={pending ? [pending.skill.name] : []}
      isBulk={false}
      canFork={pending !== null && canForkPending(pending)}
      losses={pending ? namedEditLosses([pending.skill], pending.losses) : []}
      onFork={() => void forkAndUpdate()}
      onOverwrite={() => void overwrite()}
      onCancel={() => {
        if (pending) settle(pending.skill.name, false);
        nextQuestion();
      }}
    />
  );

  /** "Pull latest" for one row: a fork merges upstream, any other skill takes the guarded update.
   * Reports the outcome as a toast and never throws, so a row menu can fire and forget. A second
   * pull of the same skill while one runs, here or from the dialog, is dropped: the menu closes at
   * once, so a user who sees nothing happen picks it again, and two `npx skills update` runs on one
   * folder race. `onSettled` hears once how it ended - also after the dialog, with `false` when
   * the user cancels it, and at once with `false` when the pull is dropped. */
  const pullLatest = async (skill: InstalledSkill, onSettled?: (ok: boolean) => void) => {
    if (updating.current.has(skill.name) || settlers.current.has(skill.name)) {
      onSettled?.(false);
      return;
    }
    updating.current.add(skill.name);
    if (onSettled) settlers.current.set(skill.name, onSettled);
    try {
      if (skill.source_kind === "fork") {
        // The fork's pull and its plugin installs are separate updates: a failed pull must not
        // hold the plugins back, and a fork whose only update is a plugin has nothing to pull.
        const owner = skill.deployments.find((copy) => copy.owner_kind === "fork")?.owner_id;
        const approved = await approveReportedUpdate(skill, owner);
        if (!approved) {
          settle(skill.name, false);
          updating.current.delete(skill.name);
          return;
        }
        let failed = false;
        await pullForkAndUpdatePlugins(
          skill,
          async () => {
            const pull = await pullForkUpstream(
              lifecycleTargetForPark(skill),
              approved.includes(owner ?? ""),
            );
            if (pull.draft) failed = true;
            return pull;
          },
          (toast) => {
            if (toast.type === "error") failed = true;
            addToast(toast);
          },
          updatePluginInstall,
        );
        settle(skill.name, !failed);
      } else {
        await requestUpdate(skill, {
          onFinished: ({ success }) => settle(skill.name, success),
        });
        if (life.current.closed) settle(skill.name, false);
      }
    } catch (error) {
      // An `if`, not a conditional expression: the React Compiler can't compile a value block
      // directly inside a try/catch statement.
      let message = "Unknown error";
      if (error instanceof Error) message = error.message;
      addToast({ type: "error", title: "Couldn't update", message });
      settle(skill.name, false);
    }
    updating.current.delete(skill.name);
  };

  return {
    requestUpdate,
    pullLatest,
    isResolving: resolvingSkills.size > 0,
    dialog,
  };
}
