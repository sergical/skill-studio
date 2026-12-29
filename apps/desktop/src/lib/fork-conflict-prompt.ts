// ============================================================================
// Fork conflict prompt - Hands a pull that waits in a draft to an agent. The
// CLI prints the draft's folders and how to resolve them, so the prompt only
// has to name the skills and the command.
// ============================================================================

import { CLI_COMMAND_PREFIX } from "@skill-studio/lib";
import type { Toast } from "@skill-studio/lib";
import { addToast } from "./toast";

/** A folder name is not always one plain shell word. */
const shellWord = (name: string) =>
  /^[\w.][\w.-]*$/.test(name) ? name : `'${name.replace(/'/g, `'\\''`)}'`;

/** What an agent needs to finish the update of forks whose edits overlap upstream's. */
export function forkConflictPrompt(skillNames: string[]): string {
  const one = skillNames.length === 1;
  return [
    `Finish updating my forked skill${one ? "" : "s"} in Skill Studio: ${skillNames.join(", ")}.`,
    `My edits and upstream changed the same lines, so ${one ? "the update waits in a draft and the skill did" : "each update waits in a draft and the skills did"} not change.`,
    `Run ${one ? "this command" : "these commands"}. ${one ? "It prints" : "Each one prints"} the draft and how to resolve it:`,
    ...skillNames.map((name) => `- \`${CLI_COMMAND_PREFIX} fork pull ${shellWord(name)}\``),
    "Follow those steps until the command says it pulled the update. Then tell me which of my edits you kept and what upstream changed.",
  ].join("\n");
}

/**
 * The Copy prompt button for a toast about held pulls, and the time to choose
 * between it and the editor. `undefined` when no pull is held.
 */
export function forkConflictHandOver(
  skillNames: string[] = [],
): Pick<Toast, "action" | "duration"> | undefined {
  if (skillNames.length === 0) return undefined;
  return {
    duration: 20_000,
    action: {
      label: "Copy prompt",
      onClick: () =>
        void navigator.clipboard.writeText(forkConflictPrompt(skillNames)).then(
          () => addToast({ type: "success", title: "Prompt copied. Paste it into your agent" }),
          () => addToast({ type: "error", title: "Couldn't copy to the clipboard" }),
        ),
    },
  };
}
