// ============================================================================
// UpdateOverwritesEditsDialog - the confirm step before Update replaces
// files the user edited. Offers a fork (keep the edits, merge the
// update in) ahead of the overwrite. Used for one skill and for "Update all".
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
import type { NamedEditLoss } from "../../lib/skill-lifecycle-target";

/** The pending "Update will replace your edits" choice: the dialog is open while `skillNames` is not empty. */
export interface UpdatePrompt {
  skillNames: string[];
  /** False when none of the edited skills can be forked here. */
  canFork: boolean;
  unforkableSkillNames: string[];
  /** One entry per install whose update would replace edits. */
  losses: readonly NamedEditLoss[];
  fork: (unforkable?: "skip" | "overwrite") => void;
  overwrite: () => void;
  cancel: () => void;
}

function forkCopy(skillNames: string[], isBulk: boolean): string {
  if (!isBulk) {
    return `You changed ${skillNames[0]} after you installed it. Fork it to keep your edits and merge the update in, or overwrite your edits with the new version.`;
  }
  const pronoun = skillNames.length === 1 ? "it" : "them";
  return `You changed ${skillNames.join(", ")} after you installed ${pronoun}. Fork ${pronoun} to keep your edits and merge the update in, or overwrite your edits with the new version.`;
}

const FORK_LIMIT =
  "Fork works only for a skills.sh skill in the shared Global folder, with no independent agent copies.";

/**
 * `losses` are of skills that cannot be forked. One with a reason says it, once for all installs
 * that share it; the others were edited themselves.
 */
function noForkCopy(losses: readonly NamedEditLoss[]): string {
  const edited = losses.flatMap(({ label, reason }) => (reason === null ? [label] : []));
  const byReason = new Map<string, string[]>();
  for (const { label, reason } of losses) {
    if (reason !== null) byReason.set(reason, [...(byReason.get(reason) ?? []), label]);
  }
  const [it, cannot] = edited.length === 1 ? ["it", "It"] : ["them", "They"];
  return [
    ...(edited.length > 0
      ? [
          `You changed ${edited.join(", ")} after you installed ${it}. ${cannot} cannot be forked here. ${FORK_LIMIT}`,
        ]
      : []),
    ...[...byReason].map(([reason, labels]) => `${labels.join(", ")}: ${reason}.`),
  ].join(" ");
}

export function UpdateOverwritesEditsDialog({
  skillNames,
  isBulk,
  canFork,
  unforkableSkillNames = [],
  losses,
  onFork,
  onOverwrite,
  onCancel,
}: {
  /** The edited skills the update would replace; the dialog is closed while this is empty. */
  skillNames: string[];
  /** True for "Update all": the buttons say "all" and the description lists every name. */
  isBulk: boolean;
  canFork: boolean;
  unforkableSkillNames?: string[];
  losses: readonly NamedEditLoss[];
  onFork: (unforkable: "skip" | "overwrite") => void;
  onOverwrite: () => void;
  onCancel: () => void;
}) {
  const unforkableNames = new Set(unforkableSkillNames);
  const forkableNames = skillNames.filter((name) => !unforkableNames.has(name));
  const unforkable = losses.filter((loss) => unforkableNames.has(loss.skillName));
  const isUnsure = losses.length > 0 && losses.every((loss) => loss.unsure);
  return (
    <AlertDialog open={skillNames.length > 0} onOpenChange={(open) => !open && onCancel()}>
      <AlertDialogContent>
        <AlertDialogHeader>
          <AlertDialogTitle>
            {isUnsure ? "Update may replace your edits" : "Update will replace your edits"}
          </AlertDialogTitle>
          <AlertDialogDescription className="max-h-[50vh] overflow-y-auto">
            {canFork
              ? forkCopy(forkableNames, isBulk)
              : `${noForkCopy(losses)} ${isUnsure ? "Updating may replace edits." : "Updating will overwrite your edits."}`}
            {canFork &&
              unforkableSkillNames.length > 0 &&
              ` ${noForkCopy(unforkable)} Skip ${unforkableSkillNames.length === 1 ? "it" : "them"}, or overwrite the edits.`}
          </AlertDialogDescription>
        </AlertDialogHeader>
        <AlertDialogFooter>
          <AlertDialogCancel>Cancel</AlertDialogCancel>
          <AlertDialogAction variant="destructive" onClick={onOverwrite}>
            {isBulk ? "Overwrite all" : "Overwrite edits"}
          </AlertDialogAction>
          {canFork && (
            <>
              <AlertDialogAction onClick={() => onFork("overwrite")}>
                {unforkableSkillNames.length > 0
                  ? "Fork eligible and overwrite others"
                  : isBulk
                    ? "Fork edited and update all"
                    : "Fork and update"}
              </AlertDialogAction>
              {unforkableSkillNames.length > 0 && (
                <AlertDialogAction variant="outline" onClick={() => onFork("skip")}>
                  Fork eligible and skip others
                </AlertDialogAction>
              )}
            </>
          )}
        </AlertDialogFooter>
      </AlertDialogContent>
    </AlertDialog>
  );
}
