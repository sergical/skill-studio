// ============================================================================
// Copy prompt action - The toast button that hands the next steps to an agent.
// ============================================================================

import type { Toast } from "@skill-studio/lib";
import { addToast } from "./toast";

/** The button, and the time to choose between it and doing the steps by hand. */
export function copyPromptAction(prompt: string): Pick<Toast, "action" | "duration"> {
  return {
    duration: 20_000,
    action: {
      label: "Copy prompt",
      onClick: () =>
        void navigator.clipboard.writeText(prompt).then(
          () => addToast({ type: "success", title: "Prompt copied. Paste it into your agent" }),
          () => addToast({ type: "error", title: "Couldn't copy to the clipboard" }),
        ),
    },
  };
}
