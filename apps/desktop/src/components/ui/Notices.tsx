// ============================================================================
// Notices - The stack of toasts in the sidebar's empty space. Results pile up
// with the newest in front. A warning or a failure is never under the pile: a
// result that comes after it shows below it, and takes the place of the result
// before, so that the two fit under the sidebar's places.
// ============================================================================

import { Toaster, useSonner } from "sonner";
import { useOneResultBesideProblem } from "../../hooks/useOneResultBesideProblem";
import { useUsageNotice } from "../../hooks/useUsageNotice";
import type { ResolvedTheme } from "../../lib/theme";

const PILE = 3;

export function Notices({ theme }: { theme: ResolvedTheme }) {
  const { toasts } = useSonner();
  useUsageNotice(toasts.map((toast) => toast.id));
  // Newest first, as Sonner draws them.
  const problem = toasts.findIndex(({ type }) => type === "error" || type === "warning");
  const besideResult = problem > 0;
  useOneResultBesideProblem(toasts.slice(1, Math.max(1, problem)));
  return (
    <Toaster
      // In the sidebar's empty space: over the page, a toast takes the click meant for the
      // switch under it.
      position="bottom-left"
      offset={{ left: 8, bottom: 40 }}
      theme={theme}
      expand={besideResult}
      visibleToasts={besideResult ? problem + 1 : PILE}
      toastOptions={{
        style: {
          background: "var(--color-bg-elevated)",
          borderColor: "var(--color-border)",
          color: "var(--color-text-primary)",
        },
        classNames: {
          description: "select-text !text-text-secondary",
        },
      }}
    />
  );
}
