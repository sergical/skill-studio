// ============================================================================
// Pulled dotfiles - Says that chezmoi still has the old version of a skill that
// Pull just changed. The core gives the steps; this hands them to an agent.
// ============================================================================

import type { PullResult, Toast } from "@skill-studio/lib";
import { copyPromptAction } from "./copy-prompt-action";

/** A pulled skill whose dotfiles source needs the update too. */
export interface BehindDotfiles {
  skillName: string;
  steps: string;
}

export function behindDotfiles(skillName: string, pull: PullResult): BehindDotfiles | undefined {
  return pull.dotfiles_steps ? { skillName, steps: pull.dotfiles_steps } : undefined;
}

/** `undefined` when chezmoi keeps none of the pulled skills. */
export function dotfilesToast(behind: BehindDotfiles[] = []): Omit<Toast, "id"> | undefined {
  if (behind.length === 0) return undefined;
  const names = behind.map(({ skillName }) => skillName).join(", ");
  return {
    type: "warning",
    title: "Your dotfiles still have the old version",
    message: `${names}: the next chezmoi apply can put the old text back. Copy a prompt for your agent to update the source.`,
    ...copyPromptAction(
      [
        `I pulled an update of these skills in Skill Studio: ${names}. Update my dotfiles to match.`,
        ...behind.map(({ skillName, steps }) => `${skillName}:\n${steps}`),
        "Then tell me what changed in the source. Do not run chezmoi apply before that.",
      ].join("\n\n"),
    ),
  };
}
